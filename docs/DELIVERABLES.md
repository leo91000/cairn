# Persistent deliverables

Agents in Firecracker publish completed files with the built-in `cairn_workspace.publish_artifact` tool. The user sees galleries beside the associated answer, plus a **Files** button for the whole conversation. Tasks expose the same files in their result and activity views.

Images support zoom, fullscreen and comparison with the previous version. Video and audio use native browser playback with HTTP byte ranges. Markdown and code have inline readers. PDFs use a lazily loaded PDF.js reader with page navigation and zoom; its worker, fonts and codecs are served locally. Other formats, including archives, remain downloadable.

## HTML pages

When Beacon has `CAIRN_BEACON_USERCONTENT_ORIGIN` (production: `https://cairnusercontent.com`), an `.html` or `.htm` deliverable runs as authored, scripts included. The viewer frames that origin's loader with `sandbox="allow-scripts allow-forms"` and without `allow-same-origin`, and sends the page by `postMessage` each time the loader announces itself from the opaque origin (so `location.reload()` renders it again, anchors included). The viewer names each frame with a random `frame` query parameter the loader echoes, so a site the page links to or navigates its frame to does not receive the deliverable (unless the page itself hands it the parameter, as it could send its content anyway); a page that changes its path with `history.pushState` cannot reload, since every other path is 404, and one that drops the `frame` parameter from its address (`history.replaceState`) stays blank after a reload; the loader accepts it only from the Beacon origin or an installation subdomain and replaces itself with `document.write`. The page therefore runs in an opaque origin on a separate registrable domain: it cannot reach the Cairn page, its cookies or API, navigate the top window or open popups. Forms run their script handlers, but `form-action 'none'` blocks real submissions. Browser storage (`localStorage`, cookies, IndexedDB), dialogs and downloads are unavailable, and nested frames cannot load other URLs (`srcdoc` frames work, sandboxed like the page). The loader's own `sandbox` CSP keeps it opaque even if framed without the attribute. If the loader does not announce itself (shortly after its frame loads an error page, or within 10 seconds), that deliverable falls back to the script-less preview below; the next one tries the user content origin again. A page can still show arbitrary content and send what is typed in it over HTTPS, and read the embedding Cairn origin (`location.ancestorOrigins`), so treat interactive deliverables like any untrusted web page. Popups, `target="_blank"` links and dialogs do nothing; the page cannot read the clipboard or use the asynchronous clipboard API, though a click can still copy text with `document.execCommand('copy')`. Its CSP allows inline and HTTPS scripts, styles, fonts, images and requests (CDN libraries and web fonts work) and only Cairn may frame it. Apart from `/shared/` and `/robots.txt`, every other path on that host returns 404 (other methods 405), so no Beacon route, session or installation is reachable there. In the script-less preview, inline SVG `<style>` blocks with markup-like text are still removed.

The page of a [shared conversation](BEACON.md#shared-conversations) uses a second loader at `/shared/` on the same domain. It has the same policy without `frame-ancestors`, which cannot name that page's opaque origin, and accepts a page only from a parent frame whose origin is opaque. Opened on its own, it stays blank.

Without that setting, the page is sanitized with DOMPurify and shown in a script-less `sandbox=""` frame with an offline CSP: styles and layout render; scripts, links, forms and remote resources do not.

Android runs `.html` deliverables with scripts in a WebView whatever this setting: the page loads in an opaque origin, without JavaScript bridge, storage, file access or top-level navigation, under the same content policy as the web loader. SVG images stay script-less on both platforms.

HTML chat attachments are never run: the web attachment viewer shows an excerpt and Android renders them without scripts or network.

## Publishing

```json
{
  "path": "/tmp/mobile.png",
  "title": "Mobile navigation",
  "key": "mobile-navigation",
  "group": "Navigation review"
}
```

Use the same `key` for subsequent revisions. Each version has an immutable identifier and download URL. Exact repeated publications within the same turn reuse the existing version. Different keys publish independent deliverables; `group` groups related files in galleries. The agent must wait for success before claiming a file is available. Run instructions advertise this tool automatically; local development execution without a Firecracker runner does not advertise VM export.

The source must be a regular file in the current run directory or `/tmp`. Symlinks, ancestor symlinks, parent traversal and special files are rejected. Export happens inside the guest. A private snapshot detects concurrent source writes and gives the transfer stable bytes. The runner selects the actual active VM and authorized run root; guest-supplied paths never select a host file.

The manager streams bytes into a private temporary file, verifies length and computes SHA-256. Remote node exports also carry `X-Cairn-Artifact-Size`, copied by the manager from the node channel’s existing `length` field (the runner’s private snapshot size). This preserves the exact expected size if a streaming intermediary removes `Content-Length`; when both headers are present, they must agree. An unknown or malformed size is rejected explicitly, declared and streamed sizes remain bounded to 512 MiB, and short or oversized transfers never publish. Local exports continue using `Content-Length`; the guest snapshot and its concurrent-write checks are unchanged. It rechecks the run grant, account-independent agent permissions, active attempt and chat turn before committing metadata and its activity event together. Retries do not duplicate a committed publication. Interrupted transfers remove temporary files and never publish incomplete contents. Restart recovery continues unfinished preview jobs; an interrupted transfer is retried by publishing again, rather than resumed at a byte offset.

Originals live in `DATA_DIR/artifacts/<version-id>`, with metadata in the SQLite `artifacts`, `artifact_versions` and `artifact_visibility` tables. They survive VM shutdown, restart and workspace cleanup. Include this directory together with the database in backups. Publication fsyncs file contents and the containing directory before acknowledgement. Startup reconciliation removes unreferenced files older than one hour while preserving recent transfers and every committed version. Published files and all their versions survive automatic working-environment expiration. Explicit conversation deletion removes them and revokes their shared links. See [environment expiration](CONVERSATION-RETENTION.md).

Limits: **512 MiB per file**, **2 GiB and 500 versions per run/conversation**, two simultaneous manager transfers. In the file viewer, published HTML pages (.html and .htm) render up to 25 MiB and Markdown up to 2 MiB. Automatic HTML embeds in chat remain limited to 512 KiB. Larger pages open from a link. The web viewer limits other code to 512 KiB. For large HTML pages it displays the first 524,288 UTF-16 code units in Source and copies the full source. Android keeps a source excerpt of up to 1,048,576 UTF-16 code units and shows an excerpt for oversized Markdown. These limits do not change chat attachments or original downloads. Preview jobs are serialized, have a 25-second deadline, and run with CPU, address-space and output-size limits. FFmpeg/FFprobe and Poppler are already installed in the runtime. Missing tools or unsupported codecs leave the original downloadable and mark its preview unavailable. Video playback depends on the browser's codec support; originals are not automatically transcoded.

All list, preview and download routes use the existing authenticated application session. Identifier scoping prevents retrieving another run's file via a mismatched route. Downloads set explicit media types, `nosniff`, and restrictive CSP; unrecognized files are forced downloads. Byte ranges support seeking, suffix ranges and `416` for unavailable ranges. Original files, including `?download=1`, byte ranges and HEAD, are file streams: a response that fits the 8 MB finite limit still crosses the Beacon relay and the direct DataChannel as one frame, and a larger one as a credited stream, so large files download and play. On the relay, private file transfers have their own pool of eight per installation, separate from API requests and live streams, and an account uses at most four of them on each installation. Further files, such as a gallery of originals without thumbnails, queue for up to 30 seconds instead of failing at once; the usual 30-second response deadline then applies. A transfer is cancelled after 30 seconds without file progress, like a public download, and an interrupted transfer ends with an error. A file that fits one frame may be compressed, as before; a larger one is never compressed, so its `Content-Length` and byte ranges are preserved, and it is read in whole 64 KiB relay chunks. `?metadata=1` JSON and the bounded 960 px `?preview=1` thumbnails remain finite responses. The preview UI constructs URLs from scoped identifiers rather than trusting URLs in tool output.

## Embedding media in an agent reply

Publish the file first. For an image, video or HTML preview, copy the successful tool result’s
`inlineMarkdown` into the reply in the same conversation. You can replace the
label with a short description. For example, a screenshot could appear as

```markdown
![Mobile navigation](artifact:9d7ba62f-c560-4027-8cb1-c5298492cfff)
```

Use the version’s `id` exactly as returned. A later revision with the same key
does not change this message. Only agent answers embed published HTML pages. Keep the file self-contained and under 512 KiB. Show a useful initial state without scripts. The inline preview starts without scripts or network access. A centered Play button covers the blurred preview when execution is available. The reader can run the page in place under the same policy as the file viewer, including HTTPS access, and stop it to restore the initial state. Web requires the configured user content origin for this action. Larger pages open through the file link. Use ordinary links for other files. Avoid GitHub
`user-attachments`, private URLs and local paths for embeds. No public link is
needed. To share outside Cairn by explicit request, use the returned `publicUrl`.

Both apps resolve the ID against the current conversation’s authenticated file
list on the active installation. They use the existing file viewer for the
original. The web player also supports playback in the message. Android shows
the video thumbnail when available and opens the native player on tap.
Deleted, unknown and out-of-scope IDs all show the same unavailable state.
The web app turns failed external HTTP(S) images into links. Android shows
external images as links without fetching them.

## Deleting files without deleting the conversation

The installation owner can select one or several files in **Files**, delete
the current file, or clear the conversation’s artifacts. Confirmation covers
all revisions of each selected key, even when viewing an old version. The
owner API is `POST /api/chats/{chatId}/delete-artifacts` with the same JSON
body and result as [`delete_chat_artifacts`](MCP.md). The path and body IDs
must agree. Members and public readers cannot delete files.

Publishing alone confers no deletion rights, even for the agent’s own files.
A conversation can change agents and a key can span several turns. An agent
needs an explicit installation grant to delete through `cairn_installation`.
Public MCP requires `manage`.

The database transaction removes versions and links, frees both quotas and
records the IDs for disk cleanup. Success waits for original and thumbnail
removal. If interrupted, startup and periodic conversation cleanup retry
outstanding removals. A cleanup error after commit leaves links revoked.
The message history and attachments stay intact. Old links indicate that
the file is unavailable. Reusing the key starts at version 1 with a new ID.
Downloaded copies, backups and workspace source files are unaffected.

## Verification

Local validation: 67 Rust tests, 182 application tests, six Chromium/WebKit journeys (including existing chats and attachments), and nine real Firecracker scenarios passed. Lint, rustfmt, Clippy, the frozen lockfile and the production frontend build passed. The PDF reader is loaded only when opened; its lazy bundle exceeds the existing 400 kB build-warning threshold.

- Rust integration tests publish through an authenticated run grant to a fixture runner, check concurrent retries and revisions, stop that runner, reopen the manager and retrieve original bytes/ranges. They also cover revocation during transfer, partial streams, guest path rules, and asynchronous thumbnail generation/fallback.
- The Firecracker smoke suite exports real binary files from a running guest and rejects cross-run requests, symlinks and host paths. Existing restart, cancellation, isolation and pool scenarios remain enabled.
- Chromium and WebKit journeys cover gallery placement, old/new comparison, persistence across live state updates and reload, mobile/dark/light layouts, document/PDF viewers, media and authenticated downloads. Browser fixtures are synthetic deliverables stored through the real database and served by the Rust backend; they do not call an inference provider.

PDF.js follows its [official display-layer examples](https://mozilla.github.io/pdf.js/examples/). Streaming delivery follows [HTTP range semantics](https://developer.mozilla.org/en-US/docs/Web/HTTP/Guides/Range_requests).
