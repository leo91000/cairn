# Client performance diagnostics sent to Beacon by default

Decision by Leo, 2026-10-15: app slowdowns must be observable without asking
every user to manually copy a report. Sending Android metrics to Beacon is
enabled by default and can be disabled in phone settings. The panel explains
what data is sent and how long it is retained.

This decision extends the metadata stored by Beacon in ADR-0028: it adds
technical client measurements without changing how agent work is stored on
installations. Reports are associated with the authenticated Cairn account;
they are not anonymous. They contain no conversations, conversation or
installation IDs, files, commands, URLs, email addresses, cookies, tokens,
exceptions, or stack traces.

The client sends counters and durations aggregated by screen and operation
category, its version, phone model, Android version, Java memory, and current
direct/relay route. A random identifier names a measurement window, with no
hardware or app-installation identifier. It rotates on process restart, account
switch, and local reset.

Sending works only in the foreground and after signing in, even with no
installation selected. It starts after ten seconds and repeats at most once
per minute. Disabling the setting, signing out, or backgrounding the app
cancels uploads. Errors stay silent; requests are capped at five seconds, with
no persistent queue or background retry.

Beacon validates a closed schema and enforces a 64 KiB size limit, six uploads
per minute per account, at most 256 windows per account, and 14-day retention.
Each upload replaces the latest revision of the same window; duplicates and
older revisions do not inflate counters. Deleting the account deletes its
reports. Disabling the setting stops future uploads; reports already received
follow their retention period.

An account's read API shows only its own reports. The operator analyzes
metrics by version and device via the Beacon database, using existing
operations access. No global access to diagnostics is given to app accounts.

Reading adds `receivedAt` to each report, the server timestamp of its latest
accepted revision in Unix milliseconds. It comes from the `updated_at` already
stored by Beacon, never from the client clock. A duplicate or older revision
does not refresh it. This field is read metadata; it is not part of the
closed schemas sent by clients and changes neither cadence nor retention.
Measurements remain cumulative within their window: a recent receipt does not
make old maxima recent. Compare revisions of the same window to measure an
interval.

Extension (2026-10-30): the browser follows the same default-on rule,
disableable in account settings, even without an installation. The web setting
is shared across Beacon subdomains; the Android setting stays specific to the
phone. Diagnostics belong to the personal account, outside an installation's
MCP and `cairn_installation` grants. Android keeps its schema 1 and native
frame metrics. Closed web schema 2 adds browser family, a SHA-256 fingerprint
of the built frontend's sources and dependencies, finished or in-flight API
calls, their errors/cancellations, JSON decoding, and Markdown rendering. The
fingerprint identifies the inputs of the served build, not the server commit
or a binary attestation; it includes the Node version/platform. It depends
neither on Git nor on any user-specific identifier.

The web measures event-loop delay after interactions, navigation, or an API
response, using one-shot probes throttled to at most two per second, with no
periodic wakeups while idle. Supporting browsers add Long Task durations
without reading their attribution. Absence of that API is explicit in the
report. These measurements are not GPU frames, and API durations include
network waits and connection recovery; unfinished calls remain visible
separately. They do not measure server compute time. Screen categories come
from route templates and never retain their parameters. Windows and
observations are discarded on reset and account switch; calls that span a
hidden period are not attributed to the new foreground period.

Aggregates stay in memory: at most 80 operation/screen pairs, 64 tracked
in-flight calls, 24 probe categories, eight Long Task categories, and 40 slow
samples. No report is stored in cookies or local storage; only the boolean
opt-in setting is kept there. Web uploads use the same authenticated endpoint
and global per-account limits as Android. Uploading goes straight to Beacon,
without instrumenting its own request, without `sendBeacon` or `keepalive`. An
error, setting toggle, or account switch does not reset the maximum cadence of
one attempt per minute. The panel lets users refresh, reset, and copy the
local report, and share it when the browser's native API is available.
