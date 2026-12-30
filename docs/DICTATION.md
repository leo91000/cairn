# French dictation in conversation drafts

From the composer attachment menu, choose French dictation. Pick the destination
for this clip before starting. Speak for up to 30 seconds. Stop to review the
transcript. Check names, negations, numbers and punctuation. Edit or restore the
original, then insert it in the draft. Sending the message is a separate action.
A recording cannot become a questionnaire answer. If you switch conversations,
return to the original draft to review it. Discard the clip to start again.

![Review a French transcript, restore the original or insert it into the draft](screenshots/dictation/review.png)

On the web, opening a dialog such as a private fill request stops the microphone.
Any transcription stays with the original conversation for review.

## On this device

Install a French (France) speech model through the device or browser first.
Android requires an on-device recognition service on API 31 or later. Web
requires a secure context, microphone permission and a browser supporting
local-only speech recognition with an installed fr-FR pack. The app never
selects a network recognizer, downloads a model or retries on another destination.
Recognition can work offline while the composer is open. Loading a conversation
and sending a message still require connectivity.

## On a chosen execution node

This option is available to the installation owner in existing conversations.
Local device support is independent of node support. Only use machines and
operators you trust with the **unredacted audio**. Confirm the named destination
after recording. The audio travels through the normal Cairn transport to the
installation and then to the selected node. The transcript returns for review.
Cairn never attaches the recording to a message or sends it to the coding model.

Node operators opt in by installing an offline multilingual whisper.cpp model
and CLI on the trusted host. Point the **node daemon** environment at both files.
For the installation's local execution node, configure the installation process.

```sh
CAIRN_WHISPER_CLI=/opt/whisper/bin/whisper-cli
CAIRN_WHISPER_MODEL=/opt/whisper/models/ggml-base.bin
```

For supervised Linux nodes, use a systemd drop-in for `cairn-native-node.service`
(native) or `cairn-node.service` (Firecracker). Set both variables with
`Environment=` under `[Service]`, reload systemd and restart the service after
draining work. Use a supervisor version that includes dictation support. Updating
only the daemon binary does not replace an older host script.

- The native supervisor forwards the settings only to the daemon.
- The Firecracker supervisor bind-mounts only the two files, read-only, into
  the daemon container. Use a statically linked Linux CLI or one compatible
  with that image. Avoid commas, quotes and line breaks in host paths. Restart
  after replacing either file to refresh the mounts. The guest needs no model.
- In an installation running under Compose, add read-only file mounts to
  `services.manager.volumes` and set both variables to their container paths in
  `services.manager.environment`. Recreate the manager. Keep these out of the
  runner, guest and conversation configuration.

Use absolute paths under operator control, outside conversation workspaces.
Both files and their parent directories must be protected from workload writes.
The CLI and shared libraries must work with an empty environment. Restart the
configured service. No upload or API credential is needed to configure a model.
A missing file or old node removes that destination from discovery. Discovery
does not run inference. A broken model or a slow or busy decoder fails the clip.
Check the node locally with a synthetic French WAV before offering it.

```sh
env -i "$CAIRN_WHISPER_CLI" -l fr -t 4 -ng -np -nt -otxt -of - -f - \
  -m "$CAIRN_WHISPER_MODEL" < synthetic-fr.wav
```

Tested with whisper.cpp 1.8.2 and multilingual base. Keep stdin and stdout
enabled. No shell is involved in production. Cairn constructs a WAV header over
16 kHz mono PCM16, reads at most 16 KiB of UTF-8 output and discards diagnostics.
One decoder runs at a time per process, with a 20-second inference limit.
No temporary audio file, journal entry or transcript cache is created by
dictation. A node administrator can observe data processed on that host.

The service rechecks permissions, conversation lifecycle and node eligibility
before forwarding and before returning text, and during inference. The Beacon
relay binds pending dictation to the originating login. Revoking that session
or reaching its expiry cancels the request and suppresses late replies.
Cancellation
is best effort across a disconnected network. It cannot retract audio already
delivered. Clients discard late results and the remote decoder checks its call
is still live each second. An interrupted or expired call cannot silently retry
on another machine.

## Project vocabulary

Keep one literal alias and replacement per line, for example

```text
a c p=ACP
kern=Cairn
l'appli=l’application
```

The vocabulary belongs to the project on this device. Choose **Save vocabulary**
to update it without starting the microphone or replacing manual transcript
edits. Starting a recording and reapplying corrections use only the open
review’s copy. Neither action updates the project vocabulary. To remove it,
clear the field and save. Use only public terms,
never credentials. Both apps refuse to save a vocabulary containing a recognized
secret. They check each full line and each side of the assignment. A vocabulary
does not become a recognition prompt. The apps suggest whole-word
corrections after recognition. Local review removes recognized secrets from
the original and the suggestion. The installation refuses a node transcript
containing a detected secret. The node receives no vocabulary. Transcript edits
and image comments are checked on paste and before entering a saved draft. These checks do not scan pixels. Cover sensitive areas
yourself before attaching an image.
For the programmatic workflow see [MCP](MCP.md#french-dictation).

## Visual context

Edit imported images before sending, or capture a browser or emulator from
[Live sessions](LIVE.md). Select a region or one of the historical browser
element rectangles. Check the selection, especially on moving pages. Highlight,
crop or cover sensitive pixels with an opaque mask. Only the flattened copy
enters the send path after editing. Review the result and confirm it covers
every sensitive pixel. Editing cannot recall an image previously sent.
Compare two draft images and add comments before sending. A comparison does
not publish an artifact or give the recipient Live control.

![Highlight a button in a historical Live capture and comment before attaching it](screenshots/dictation/live-selection.png)
