# Beacon and Cairn accounts

The `cairn-beacon` binary is distinct from the installation's `cairn` binary. It
owns a separate Postgres database and serves the web application. This first
account slice provides email, Google, GitHub and web passkey sign-in, management
of sign-in methods, and an empty installation screen. Installation access,
claiming, sharing and Android sign-in are separate tickets.

## Development

```sh
pnpm install --frozen-lockfile
pnpm build
docker compose -f deploy/beacon/compose.yaml up
```

Open http://localhost:4311. The development-only mailbox at
http://localhost:8025 shows the emails in memory; it never sends real email or
logs codes. Both ports are bound to loopback. The first Rust compilation takes
a few minutes. `docker compose -f deploy/beacon/compose.yaml down` stops it;
add `-v` to discard the development database and build caches.

The default `apps/web/index.html` and the beacon `apps/web/beacon.html` both enter the Cairn
account shell. There is no installation password/setup screen. For hot reload,
run `pnpm dev` with the beacon configuration variables below, including
`CAIRN_BEACON_ORIGIN=http://localhost:5178`. Vite serves the application at that
origin and proxies account requests, OAuth callbacks and relay WebSockets to
`127.0.0.1:4311`. Run the installation separately with `cargo run --bin cairn` and
claim it through the beacon account; its HTTP listener never hosts the web
application. `PUBLIC_URL` continues to describe private installation traffic.
The page of a [shared conversation](#shared-conversations) comes from the last `pnpm build`,
without hot reload.

`/privacy` is the public privacy policy, linked from the sign-in screen. The
account shell renders it without loading the session or calling the account API.
Its text describes Beacon's stored data, retention and providers; keep it in step
with them (see [production configuration](PRODUCTION-CAIRN-SETUP.md#email-oauth-and-push)).

Browser tests use the production `cairn-beacon` and `cairn` binaries, a separate
Postgres schema per worker, a real email proof and installation claim, and the
real authenticated relay. Only email delivery and external agent/provider
fixtures are synthetic. Set `CAIRN_BEACON_TEST_DATABASE_URL` to a disposable
Postgres database and build both binaries plus the web output before
`pnpm test:e2e`. Handler and worker integration tests retain a test-only relay
transport and task-author authority (`relay_fixture` / `worker_fixture`); these
add no local browser login, OAuth issuer or application hosting. See the
[native browser fixture guide](../tests/e2e/README.md) for setup and fixture boundaries.

## Production

Use the `beacon` target in `Dockerfile` and
`deploy/beacon/compose.production.yaml`. The image bundles the beacon binary
and matching web output, runs as UID 1000, and requires environment-only secrets.
The existing `deploy/beacon/compose.yaml` remains development-only.
Follow [production configuration](PRODUCTION-CAIRN-SETUP.md) for a fresh same-server
installation, proxy trust, email and OAuth. Follow the
[release runbook](PRODUCTION-CAIRN.md) for subsequent releases, approval and
Postgres rollback.
`/health` returns no-store JSON (`status`, `commit`, `runtimeId`) and verifies
Postgres availability through a cache sampled every five seconds with a
one-second timeout. HTTP probes never query the database, and startup remains
unavailable until the first successful sample. Deployment checks its exact
validated build identity.

## Configuration

Production runs `cargo build --locked --release --bin cairn-beacon`, then the
binary with the `dist/` produced by `pnpm build`. Configure the following env
variables through the operator's secret management:

| Variable | Meaning |
| --- | --- |
| `CAIRN_BEACON_DATABASE_URL` | Required Postgres URL, separate from installation SQLite |
| `CAIRN_BEACON_ORIGIN` | Required browser origin, HTTPS except localhost/loopback development; no path, query, or fragment |
| `CAIRN_BEACON_INSTALLATION_SUBDOMAINS` | Optional boolean, default `false`; serve registered installation slugs on child hostnames after wildcard DNS/TLS is ready |
| `CAIRN_BEACON_LISTEN` | Bind address, default `127.0.0.1:4311` |
| `CAIRN_BEACON_WEBHOOK_KEY` | Stable, randomly generated 32-byte key encoded as 64 hex characters. Enables webhook ingress and encrypts source configurations and pending deliveries in Postgres. Store it separately from the database. |
| `CAIRN_BEACON_TRUSTED_PROXIES` | Comma-separated proxy IPs/CIDRs; empty by default |
| `CAIRN_BEACON_WEB_DIR` | Frontend output directory, default `dist` |
| `CAIRN_BEACON_USERCONTENT_ORIGIN` | Optional bare origin on a registrable domain separate from Beacon (production `https://cairnusercontent.com`), same scheme as Beacon; runs HTML deliverables with scripts. See [HTML pages](DELIVERABLES.md#html-pages) |
| `CAIRN_INSTALLATION_IMAGE` | Tested immutable `ghcr.io/leo91000/cairn@sha256:<64 lowercase hex>` approved for new and automatic installation updates; unset returns 503 from `/install/release` |
| `CAIRN_BEACON_EMAIL_FROM` | Required sender address on a verified email domain |
| `CAIRN_BEACON_EMAIL_KEY` | Required email provider bearer key; never logged |
| `CAIRN_BEACON_EMAIL_ENDPOINT` | Default `https://api.resend.com/emails`; override only for the loopback development setup |
| `CAIRN_BEACON_GOOGLE_CLIENT_ID`, `CAIRN_BEACON_GOOGLE_CLIENT_SECRET` | Optional pair, enables Google sign-in |
| `CAIRN_BEACON_GITHUB_CLIENT_ID`, `CAIRN_BEACON_GITHUB_CLIENT_SECRET` | Optional pair, enables GitHub sign-in |

The production adapter uses [Resend's send-email contract](https://resend.com/docs/api-reference/emails/send-email)
(`from`, `to`, `subject`, `text` over HTTP). `EmailSender` is the replaceable
interface for integration tests and other delivery implementations. Delivery
errors are generic, never provider bodies. No code is returned to the client.
Automatic, checksum-checked database migrations run at startup; the database role
needs migration permissions. All filenames use `YYYYMMDDHHmm` versions. The
upstream SQLx migration macro is imported directly from `sqlx-macros`: the full
`sqlx` facade resolves a conflicting SQLite dependency even in Postgres-only
builds. A build script tracks the directory so adding a migration recompiles it.
Rate limits are shared through Postgres.

<a id="next-release-recreate-the-beacon-database"></a>

### Beacon database compatibility and historical reset

The refactor campaign replaces all 28 historical migrations with one initial
schema. Databases with an incompatible historical SQLx ledger have no automatic
upgrade path in this refactor. Check the persisted ledger against the exact image
before promotion. A mismatch blocks routine rollout until a data-preserving
migration is prepared; it does not authorize deleting Beacon data. The installation
database follows its own
[data-preserving upgrade procedure](PRODUCTION-CAIRN.md#data-preserving-upgrades).

The destructive historical reset below requires a separate explicit instruction
to discard Beacon accounts and access state. It is not part of a routine release
or installation upgrade. Only for that separately authorized reset:

1. Stop Beacon and keep its public ingress closed.
2. Recreate its database as an empty database, retaining the configured database
   role and connection settings. Do not copy the old SQLx ledger or account rows.
3. Start the new Beacon binary with its matching web bundle. Startup applies the
   initial migration. Verify account sign-in on the empty database before reopening
   ingress, then reconnect Android with the matching app version.
4. Recreate accounts and explicitly recover or claim the retained installations. Sessions,
   passkeys, sharing, MCP grants and notification registrations must be set up again.

Historical incompatible ledgers fail SQLx validation; preserve them for migration
and recovery rather than recreating them during a routine rollout. Beacon,
installations and apps must use the current protocol;
a different version is rejected with an update-required message.

Only **one beacon relay process** is supported for deployment. Route all browser
account/access mutations, installation API requests and relay WebSockets to that
process. Logout, detachment, member removal, token rotation and **Revoke and forget**
notify only its in-memory relay registry; there is no inter-process revocation
notification. Sticky routing per installation alone does not provide immediate
session revocation across installations. Persisted checks eventually detect
machine revocation in another process, but do not make that deployment supported.
Do not add beacon replicas until shared connection routing and revocation
notifications are implemented. [single-relay-process decision](adr/0032-single-official-relay-process.md)
records this restriction of spec #43 and the persisted-check tolerance trade-off.
Terminate TLS at the public origin with a reverse proxy. The service checks the
configured origin on every account mutation. IP limits use the TCP peer unless
it matches `CAIRN_BEACON_TRUSTED_PROXIES`. In that case they use the rightmost
`X-Forwarded-For` address outside the trusted proxy ranges, across all account
and machine endpoints. Each trusted proxy must append its actual peer address.
Trust only your controlled proxy hops; headers from other peers are ignored.
Missing or malformed trusted suffixes fall back to the TCP peer. All beacon
IP quotas then group native IPv6 clients by /64. IPv4 clients (including
IPv4-mapped IPv6) keep their exact address buckets. Addresses in one /64 share
the allowance, while distinct prefixes remain independent; rotating interface
identifiers does not create a new budget. This does not group proxy trust ranges
or account/email/grant quotas. Existing IPv6 address buckets expire normally;
the first request after this upgrade starts the new prefix bucket. Do not expose
Postgres or the development mailbox publicly.

The beacon SPA denies embedding with `frame-ancestors 'none'` and
`X-Frame-Options: DENY`, including deep links, to protect account and claim actions
from clickjacking. HTTPS beacon origins also send `Strict-Transport-Security:
max-age=31536000` through the TLS-terminating proxy; loopback HTTP development
does not set HSTS. Relayed responses keep their existing sandbox policies.

Codes expire after 10 minutes and allow five failed verification attempts per
challenge, with a shared ceiling of fifty failures per mailed code. An exhausted
challenge is refused without spending other challenges' attempts. Requesting
another code while an unexpired code still has a global budget returns a fresh
challenge for the same mailed code, without sending another email or resetting
its original expiration or global failures. Consuming the code invalidates every
challenge. This lets the mailbox owner sign in if a third party requested the
code first or exhausted their own challenge, including during the delivery
cooldown or after the address's delivery budget is exhausted.
At fifty failures, the code is unusable for every challenge; the next request must
send a new code within the same per-address delivery budgets. During the cooldown
or after those budgets are exhausted it returns 429, never a challenge for a dead
code. A distributed attacker can still exhaust global codes and the address's
delivery budgets to deny email sign-in temporarily; passkeys and OAuth remain
available.
Code requests are limited to ten per minute per resolved client. New email deliveries
are limited to one per minute per normalized email;
verification is limited to thirty per minute per resolved client. Each address
can receive at most six codes per hour and twenty per day. These delivery budgets
are committed together under an address lock, so concurrent processes cannot
replace a pending proof or exceed either budget. Limits are atomic in
Postgres and survive process restarts. Expired challenges, sessions, invitations and rate buckets are
removed by an hourly maintenance task, also run once at startup. Expiration is
enforced on reads without waiting for cleanup. Email addresses are trimmed and lowercased.

Sessions expire after seven days. Only their SHA-256 digest is stored. Cookies
are HttpOnly, SameSite=Lax, host-only, Path=/ and Secure on HTTPS. Account
responses use Cache-Control: no-store. Logout requires the session's CSRF token
in `X-CSRF-Token` plus the exact origin, deletes the server session and clears
the cookie. Login also requires the exact origin to prevent login CSRF.

## OAuth and web passkeys

Register a web OAuth client with Google and an OAuth app with GitHub. Register
these exact callback URLs, using the configured `CAIRN_BEACON_ORIGIN`:

- `/api/account/oauth/google/callback`
- `/api/account/oauth/github/callback`

Configure both client credentials for each enabled provider. An incomplete pair
fails startup; unconfigured providers are hidden on the sign-in screen. The
Compose development setup reads the four optional credential variables from the
operator's environment. Credentials and provider tokens are never returned to
the browser or forwarded to installations. Provider access tokens are never
stored; no refresh tokens are requested. After reading a GitHub identity,
including a rejected identity, the provider module calls
[Delete an app token](https://docs.github.com/en/rest/apps/oauth-applications#delete-an-app-token)
with the application's HTTP Basic credentials. It requires the documented 204
acknowledgement before issuing a Cairn session; redirects and other responses fail
closed. The endpoint uses the API prefix of the configured GitHub `/user` URL,
followed by `/applications/{client_id}/token`. Loopback provider fixtures use the
same rule. Google identification tokens are discarded locally. A failed GitHub
revocation blocks sign-in and discards the local token; it cannot guarantee that
the unreachable provider has invalidated it. No token is retained for retries.

Google uses `openid email` and the
[verified email from UserInfo](https://developers.google.com/identity/openid-connect/openid-connect).
GitHub requests only `user:email` and uses its
[verified primary email](https://docs.github.com/en/rest/users/emails), ignoring
the public profile's email. GitHub sign-in provides no repository access to
agents. Verified emails are normalized exactly like email-code sign-in and
can create a new Cairn account. For an existing account, a new Google identity is
automatically attached only when Google is
[authoritative for the email](https://developers.google.com/identity/sign-in/web/backend-auth):
`@gmail.com`, or a verified Workspace `hd` matching the email's domain. Other
Google emails and GitHub require a confirmed Cairn session to link. Once linked,
the identity remains a normal sign-in method. Lookups use `(kind, subject)` before
the provider's mutable email, so an email change preserves the original Cairn
account and installation access even if that new email belongs to another Cairn
account. Removed methods remain unusable until explicitly re-linked. An identity
already attached to a different account is rejected; a new identity linked while
signed in must match the current account's verified email. Re-linking an identity
already belonging to that account does not move it or change its verified email.
Concurrent first sign-ins reuse the same account and
method without a uniqueness error.

Default endpoints are the beacon Google and GitHub endpoints. Tests replace
only their HTTP endpoints. Operators can override
`CAIRN_BEACON_{GOOGLE,GITHUB}_{AUTHORIZATION_URL,TOKEN_URL,USERINFO_URL}` and
`CAIRN_BEACON_GITHUB_EMAILS_URL`; endpoints require HTTPS, except HTTP loopback
endpoints when the beacon origin is also loopback. OAuth uses authorization
codes, S256 PKCE and a five-minute, single-use state bound to an HttpOnly browser
cookie. Explicit linking checks the initiating session and CSRF token and requires
an independent email/passkey proof from the last five minutes in that session.
The proof is checked before spending the start quota and again under the account
lock before creating the challenge. The callback checks its bound session and
proof before contacting the provider and again after waiting for the account
lock, immediately before linking. A session alone cannot add a durable OAuth
sign-in method. Confirm identity from Sign-in methods, then explicitly retry the
link; confirmation never starts provider navigation automatically.
OAuth cancellation or invalid identity returns a generic sign-in error. An
existing email that needs explicit linking instead directs the user to email
sign-in and Sign-in methods. An expired linking proof returns to Sign-in methods
to reconfirm. Provider outages return HTTP 503 with a safe retry page and no
provider response body or new Cairn session. The retry returns to the app with a
distinct unavailable message.
OAuth and passkey browser cookies are cleared after completion or rejection.

Passkeys use [webauthn-rs](https://docs.rs/webauthn-rs/latest/webauthn_rs/)
for signature, origin, relying-party and required user-verification checks. The
relying-party ID is the exact beacon origin's hostname; changing it invalidates
existing passkeys. Use an HTTPS hostname in production and `http://localhost`
for local passkey development. IP origins still support email/OAuth sign-in but
do not offer passkeys. The web uses the browser's WebAuthn JSON methods; older
browsers receive an unavailable message and can use email or OAuth instead.
Passkey sign-in is discoverable: the browser selects a resident key without an
email lookup. Start options are identical for known, unknown and omitted emails
and contain no credential IDs. Registration requires a resident credential.
Adding a named passkey requires a current session, origin, CSRF token and an
independent email-code or existing passkey proof from the last five minutes in
that session, checked at both registration start and finish. A session alone
cannot enroll an attacker's passkey to manufacture a deletion proof. The Sign-in
methods screen offers Confirm identity before registration; OAuth users can
confirm a code sent to their verified account email. Up to
20 passkeys can be registered per account. Registration and authentication states
stay only in Postgres, expire after five minutes and are consumed once, even on
invalid proofs. Only public credentials are stored. Removing a passkey also
invalidates challenges already issued for it. Removing any sign-in method
requires the same recent independent proof as registration, checked before and
after waiting for the account lock. OAuth alone cannot remove recovery methods.

Sign-in methods are managed from **Settings → Account** and from the empty installation screen. Concurrent
removals lock the account and preserve at least one method. Removed email and
OAuth identities remain recorded so an unauthenticated sign-in cannot silently
re-enable them. Re-enable email by confirming a code while signed in; re-link
Google/GitHub while signed in. Removing a method leaves active sessions intact;
sessions can be ended separately under **Where you are signed in**. OAuth/passkey requests have
persisted rate limits, using the same trusted-proxy resolution as email sign-in.

## Validation

Use a disposable Postgres database that can create schemas. Each Rust test owns
an isolated schema. Use the backend launcher to isolate live agent credentials:

```sh
CAIRN_BEACON_TEST_DATABASE_URL=postgres://cairn:test-only@localhost/cairn_beacon_test pnpm test:backend -p cairn-beacon
CAIRN_BEACON_TEST_DATABASE_URL=postgres://cairn:test-only@localhost/cairn_beacon_test pnpm test:backend
cargo build --locked --bin cairn-beacon
CAIRN_BEACON_TEST_DATABASE_URL=postgres://cairn:test-only@localhost/cairn_beacon_test pnpm test:e2e --project=journeys-beacon-account
```

CI supplies Postgres for both integration and browser tests. Browser tests run
the real beacon binary and replace only external email delivery with an HTTP
mailbox. They cover email sign-in, invalid codes, empty installations, reload,
responsive widths, sign-out, OAuth linking/removal and passkey registration,
sign-in/removal with Chromium's virtual authenticator. API tests use HTTP OAuth
providers and a software WebAuthn authenticator (a client adapter supplies its
locally retained credential and user handle for discovery), including unverified emails,
replay, explicit re-linking and concurrent removal of the final methods. The installation remains untouched by this slice.

## Installation sharing

An owner opens **Settings → Installation → People** to see members and
pending invitations, invite a verified email address, cancel an invitation or
remove a member. The invitation screen warns that members use the owner's
coding-agent accounts and secrets. Invitations are sent through the existing
email adapter, expire after seven days, and cannot duplicate a pending invitation
or an account that already has access. Delivery failure removes the invitation
so the owner can retry.

The email links to `/?invitations=1`, where a recipient can sign in or create a
Cairn account and accept invitations addressed to that verified email. Invitations
are also listed in **Settings → Installation**, including for people who
already have an installation. A member can choose **Leave installation** in
**Settings → Sensitive zone** and confirm; returning requires a new invitation.

The beacon HTTP routes are:

- `GET /api/account/invitations` and `POST /api/account/invitations/{id}/accept`.
- `GET /api/installations/{id}/sharing` for the owner's member/invitation list.
- `POST /api/installations/{id}/sharing/invitations` with `{ "email": "…" }`.
- `DELETE /api/installations/{id}/sharing/invitations/{invitation}` to cancel.
- `DELETE /api/installations/{id}/sharing/members/{account}` to remove a member.
- `DELETE /api/installations/{id}/sharing/membership` to leave.

Mutations require the beacon session, origin and CSRF token. Accepting an
invitation and changing membership serialize on the installation record.
Removal and departure call the existing relay revocation mechanism after commit:
open chat/run streams close immediately, the next request is denied, and the
installation's runs and other accounts remain unaffected. The installation
receives the beacon account and role through its existing trusted identity.

Members can read agents, projects and skills, and create conversations and work
with the agents the owner lets them use: each agent page has an owner-only **Who can
use it** section on web and Android ([ADR-0075](adr/0075-plugin-hooks-rules-and-scoped-grants.md)).
A new agent is the owner's alone, and new memberships and re-invitations receive no
automatic access. Each access entry belongs to one membership: when an authoritative
membership snapshot no longer lists that membership, the entry ends. An unavailable
or missing policy leaves existing entries unchanged.

Starting,
continuing (sending or editing a queued message, attaching files, resuming a paused
queue, retrying or resuming a run, compacting, switching the coding
agent), steering, answering or cancelling an agent's question, launching by hand,
deleting or restoring a conversation and cleaning up a task run's workspace require
access to its agent; creating or editing a task requires access to the agent it is
saved on, so an author can move a suspended task to an agent they may use. Every
member still sees every conversation and why it stopped, and can pause or stop any
conversation or run and pause or archive any task. Renaming a conversation and
removing a message still waiting in its queue stay open to every member too: neither
makes the agent work. Access is checked when a message is sent or queued: a message a member queued
while they had access is still delivered after the owner removes it, unless someone
removes it from the queue first; their scheduled tasks on that agent are suspended.
A delegated task's title is still shown to its requesting agent, as every
title is to an agent with installation access. A delegated
task can be directed with access to its requesting conversation's agent. The
installation refuses management of agents, projects, skills, nodes, coding-agent
accounts, connections, secrets and settings. The web hides these actions and
owner-only pages, skips owner-only requests in shared views, and offers skills for
reading only.

## Public deliverables and MCP access

Public deliverable URLs are `/api/public/installations/{id}/artifacts/{token}`
on the beacon origin. The installation retains file bytes, share-token
verification and revocation. The public request carries no account identity,
cookie or bearer credential through the relay, and permits only GET/HEAD of
that file. Recipients need no session. Revoking visibility or deleting the conversation invalidates the link.
Republication creates a new link.
An offline installation returns 503 with an explicit offline message.

Beacon imposes no-store, nosniff, a sandbox CSP, no-referrer and
noindex headers on public responses, including errors. Headers from an
installation cannot relax this policy. Downloads and byte ranges use the
anonymous CORS policy (`Access-Control-Allow-Origin: *`, without credentials) and
existing credit-controlled relay streams, including files larger than a
finite relay frame. The service never persists their contents.

### Shared conversations

A conversation link is `/api/public/installations/{id}/conversations/{token}`. A browser
that opens it gets `shared.html`, a page of the web app that draws the conversation as Cairn
does (ADR-0113). The page is the same for every link. It then reads `?data=1` at the same
address, `&before=` for earlier messages and `&message=&offset=` for the rest of a long one,
and its files under `/artifacts/{file}`. The installation checks the link on each of these
requests.

The page is served with a sandbox CSP without `allow-same-origin`: it runs in an opaque
origin, without the reader's cookies, storage or account API, and only runs scripts of the
build. `/assets/` and `/pdfjs/` therefore answer `Access-Control-Allow-Origin: *` to a request
from an opaque origin (`Origin: null`), and to no other: a tab left on an installation's old
address must fail to load the app's files from the new one, rather than start a second copy.

Beacon recognizes a browser by `Sec-Fetch-Mode: navigate`, which browsers send over HTTPS and
to localhost. Every other reader, and any address with `?plain=1`, gets the installation's own
document, without scripts. Browsers without scripts are sent to it, and so is the page when
the installation is too old to answer with data.

Reads of the data and of the plain document count toward the 30 public requests per minute of
an address. Files of a conversation have their own 300 per minute, since one page can hold many
images. These requests wait for a slot instead of failing at once. They take at most three of
the installation's four public slots, and original files at most two, so that long transfers
leave room for text and previews.

External MCP clients use the beacon `/mcp` URL. Discovery is at
`/.well-known/oauth-protected-resource/mcp` and
`/.well-known/oauth-authorization-server`; `/oauth/register` registers public
clients. Authorization uses the Cairn account session, an explicit installation
choice and S256 PKCE. Codes expire after five minutes; access tokens after an
hour. Refresh tokens rotate, expire after 30 days and revoke their entire
authorization when a used token is replayed. A resource parameter, when supplied,
must match the beacon MCP URL. Only credential digests are retained.

Create, list and revoke grants at `/api/installations/{id}/tokens` (DELETE
`/{grant}`), using the beacon session, origin and CSRF rules. Personal tokens
last 30 days and are returned once. Every credential is pinned to that
installation and its read/run/manage scopes; it stops working after revocation,
detachment or account deletion. Installation management permissions remain
reserved for its owner. Use Settings in the current installation to manage them.

Public file downloads have four dedicated relay slots per installation, separate
from authenticated API and live streams. Idle downloads are cancelled after 30
seconds without file progress, independently of downstream reads. HTML and SVG
are always served as attachments, and Content-Length is preserved for downloads,
byte ranges and HEAD responses.
Public files and the reads of shared conversations, apart from their files, are also
limited together to 30 requests per minute per resolved client across installations,
using the existing persisted rate-limit module. Resolution follows the trusted proxy
rules above, then the IPv6 /64 grouping; untrusted forwarding headers cannot choose a
quota. Authenticated account routes use their own quotas.
Dynamic registration permits ten attempts per minute per resolved client
(IPv6 /64 or exact IPv4). Token exchange permits sixty. Account-level consent
and per-grant call budgets remain separate. MCP authorization and personal
tokens stay reserved to installation owners, including the `manage` scope.

Registrations record `created_at` when created. Hourly maintenance removes expired
MCP tokens and grants (cascading their tokens/code tombstones), and expired unused
codes. Consumed codes of active grants and unexpired used refresh tokens remain
for replay detection. It then
deletes registrations at least thirty days old with no remaining grant or code.
A client with an active grant or pending code is preserved regardless of its
registration age; refresh rotation can therefore keep its authorization alive.
After revocation or expiry, an old registration becomes eligible for deletion
and that client must register again before its next authorization. Fresh
registrations without grants remain usable throughout their grace period.
Maintenance skips clients locked by an in-flight consent/exchange and retries
next hour; consent rechecks the client under a lock before issuing a code.
Cleanup locks its candidates, then rechecks references with a fresh snapshot so
a concurrent consent cannot abort the maintenance transaction.
No client secret, provider token or installation content is added to Postgres.

Used authorization code digests remain linked to the issued grant. A replay
with the matching client, redirect and PKCE proof revokes the whole token family,
including rotated refresh tokens. Revocation removes the consumed code too.

MCP calls are limited to 120 requests per minute per grant using persisted rate
buckets. Each grant admits at most four simultaneous uploads or remote requests
in the relay process; refresh rotation shares the same allowance. Excess calls
return 429 before reading their bodies. Bodies are limited to 8 MB and ten
seconds total, and are read before reserving installation capacity. The service
rechecks the credential after upload completion and again before dispatch, so
revocation cannot leave slow uploads occupying the owner's relay slots. An
upload timeout returns 408 and releases admission. Admitted remote work retains
its grant permit until the installation responds, even if the caller disconnects.

## Account security and audit (#59)

**Settings → Account** and **Account security** on the welcome screen list the active
sessions under **Where you are signed in** and the account's audit events under **Access
history**. Each session shows the browser and system named by its unverified device
description (bounded to 256 characters, with control and Unicode bidi characters removed),
or the description itself when Cairn does not recognise it, with its sign-in date and
expiration. The web adds the whole description when two
devices have the same short name. Their public IDs are
independent of bearer digests and CSRF tokens. Expired sessions are hidden.
`GET /api/account/sessions` returns these records; `DELETE
/api/account/sessions/{id}` revokes one, and `POST
/api/account/sessions/revoke-others` preserves the caller while revoking every
other device. Revoking the current session also clears its cookie. Mutations
require the exact origin and CSRF, are limited to 30 per minute per account,
and close that session's relay bodies before returning. Other sessions and
already admitted agent work continue. Session creation and expiry remain the
same for email, OAuth and passkeys. Routine upgrades preserve the database and
existing sessions. A separately authorized destructive database reset ends all
existing Beacon sessions; users must sign in again after that reset.

Deletion requires typing the verified account email and confirmation in the
web. `POST /api/account/delete` accepts `{ "email": "…" }`, uses the caller's
identity, and requires origin and CSRF (five attempts per minute per account).
In one transaction it detaches owned installations, clears their sharing,
MCP grants, authorization codes and device claims, removes the account's other
memberships, invitations, pending email proofs, sign-in methods and sessions.
Every affected tunnel or member/session body is closed immediately after commit.
No request deletes installation data or stops admitted work. Owned installations
remain unclaimed under their existing IDs; run `cairn claim` on each machine and
restart its manager to recover access. Members never inherit ownership.
Deleting a member preserves other people's installations and sessions.
Account deletion, installation detachment, definitive installation revocation,
sign-in method removal, invitations, member removal, personal token creation,
MCP consent approval and revocation of other devices (individually or together)
require an email-code or user-verified passkey proof from the last **five minutes**, in the **calling session**. A fresh email
or passkey sign-in qualifies; OAuth sign-in alone does not. The web asks
for an explicit confirmation before enabling deletion, including after a reload
or cancelling and reopening the form. Reconfirm if the five-minute window expires.

The proof grants a **reusable five-minute window**, not a one-use authorization:
several sensitive actions can use it in that session until it expires. The email
code or WebAuthn challenge itself is still consumed once. `web_sessions.last_proof_at`
records the last independent email/passkey proof, not an OAuth login or session
activity. The web bundle and Android app use the same proof policy.

The installation actions expose **Confirm identity** in their confirmation form;
after verification the app returns to that form without performing the action.
Sign-in methods offers the same control for both registration and removal,
including email confirmation on browsers without WebAuthn support. Sharing,
personal token creation, MCP consent and active sessions offer it too. The forms
preserve invitation addresses, token names/permissions and the selected
installation, and on the web verification never automatically repeats an operation.
On Android, changing a sign-in method or approving an MCP client goes on by itself
once the identity asked for it is confirmed; closing the confirmation gives it up.
Signing out the current device, denying consent, cancelling an invitation,
leaving an installation and revoking an existing grant do not require this proof.

`POST /api/account/reauth/email` accepts the existing email-code challenge and
code, using the normal delivery and verification limits. It checks the proof's
address against the caller's account, consumes the code once, and confirms only
this session. It neither enables a removed email sign-in method nor issues a new
session. An OAuth-only account can still prove control of its verified mailbox.
The same delivery cooldown applies when confirming just after email sign-in.
`POST /api/account/passkeys/reauth/start` and `/finish` use the existing WebAuthn
implementation, with a single-use challenge bound to the current account/session.
A passkey belonging to a different account cannot confirm the caller. Origin,
CSRF, current session and current credential checks remain mandatory. Confirmation
preserves the session bearer, CSRF and expiration; other devices are unaffected.
Sensitive actions return 403 without a recent proof before taking account/access
locks. Unconfirmed attempts do not spend the operation's rate budget.
Each action rechecks the current session and proof after waiting for all its
account/installation locks, immediately before mutations. Installation removal
locks the account then its installation, consistently with account deletion.
Sharing changes and new grants use the same order and revalidation. Their account
lock serializes mutations without blocking an OAuth exchange's foreign-key check
while that exchange holds an installation read lock.
Rejected actions preserve the installation, sharing and live streams; successful
removal retains the existing transaction and relay-revocation behavior.

Deletion shares the address lock with code delivery/verification, rechecks the
session against the current clock after waiting, and retries a rolled-back
Postgres deadlock at most twice. Persistent contention returns the existing
storage-error response; no relay access is revoked before a successful commit.

`GET /api/account/audit` returns at most the latest 100 events belonging to the
caller or their installations during their ownership period. Members see only
their own actions. It requires a current beacon session and uses no-store.
Audit entries accompany successful claims (including device recovery),
detachments, definitive revocations, invitations/acceptances/cancellations/delivery failures,
member removals/departures, session revocations and account deletions in the same
Postgres transaction. Failed authorization or rolled-back changes add no event.
The service stores only action, time and opaque actor/installation/target IDs;
never emails, names, credentials, request bodies or conversation content.
Pseudonymous incident metadata survives account/installation deletion for 90
days. Deleted-account entries are no longer available through its account API.
Audit audiences are opaque IDs without account foreign keys, so recording a
member departure never locks another owner's account. Deletion clears its own
audience IDs in the same transaction and retains only pseudonymous incident data.
The journal is **not append-only at database level**: account deletion updates
its audience IDs to NULL and maintenance deletes expired records. Application
mutations use a closed action enum and named event fields; operators with write
access can still alter the database. The initial schema includes the actor index
and proof column. Only a separately authorized destructive database reset removes
the Beacon database and its audit history; routine releases preserve them.
Reads enforce retention immediately; hourly maintenance removes expired rows.

Operators investigate the full retained history using their protected Postgres
access, without adding a public operator role or endpoint:

```sql
SELECT id, created_at, action, actor_id, installation_id, target_id
FROM account_audit
WHERE created_at > now() - interval '90 days'
ORDER BY id DESC;
```

Restrict database access and exports to operators. The account endpoint's bound
is a recent-activity view, not an exhaustive export. The single-relay-process
restriction in the [single-relay-process decision](adr/0032-single-official-relay-process.md) still applies to immediate session/account revocation.

The invitation email keeps the installation name as plain text with only letters,
numbers, spaces, hyphens and underscores; URL/email punctuation is replaced by
spaces. The real name remains visible in the authenticated app. Alongside the
10/minute attempt limit, an account can attempt at most 20 invitation deliveries
per 24-hour window across its installations. Cancellation/reinvitation cannot
reset that budget; failed delivery still consumes it. Rejected ownership checks
and duplicate invitations do not consume the daily delivery allowance. Installation
GitHub repository discovery is reserved to its owner, like its coding accounts.
Members can read the agent list and avatars, while individual agent management
routes remain owner-only.

Browser streams have eight simultaneous slots per Cairn account in the beacon
process, across installations and sessions. This complements the existing
24-stream/32-request limits per installation; cancellation, expiry and revocation
release the allowance together with the remote subscription. Extra streams return
503 and use the client's existing retry behavior. MCP grants and public downloads
retain their independent allowances. Private deliverable files have their own
pool of eight transfers per installation, of which each account may use four.
Further files queue for up to 30 seconds, and a transfer is cancelled after 30
seconds without progress. Filling one member's eight streams leaves
installation slots for the owner's live views and ordinary requests.

## Web push notifications

Devices belong to a Cairn account, not an installation. Open **Notifications** in
the beacon account screen, or **Settings → Account → Notifications**, to enable or
disable this browser once for all owned and shared installations. Installation
settings no longer contain device registration. Android native push is handled
separately in #58.

The beacon routes are `GET /api/account/notifications`,
`POST /api/account/notifications/subscriptions`, and
`GET` / `DELETE /api/account/notifications/subscriptions/{id}`. They require the
beacon session; writes also require the beacon origin and CSRF token.
Registration requires a recent independent email/passkey proof in the calling
session, rechecked after waiting for both the account and endpoint locks. Notifications offers the
existing Confirm identity flow and returns to the panel without automatically
enabling push. Google/GitHub sign-in alone does not count as this proof:
confirm with an email code or an existing passkey before enabling notifications.
A refused registration unsubscribes the browser subscription, so the panel does
not leave an unregistered push endpoint behind. Disabling a device needs no new proof. Registration is idempotent,
limited to 50 devices per account, and a browser
endpoint has one current account. Registering it after switching accounts moves
it to the new account. A foreign account cannot inspect or remove a device.
Only supported HTTPS browser push endpoints are accepted.

Configure `CAIRN_BEACON_VAPID_PRIVATE_KEY` (the base64url P-256 private key) and
`CAIRN_BEACON_VAPID_SUBJECT` (an operator contact, `mailto:…` or an HTTPS URL) in
Beacon's private operator environment. The public key is derived
from that private key and is the only VAPID material returned to browsers. Keys
are never generated or stored by an installation. With no VAPID configuration,
the notification panel reports that push is unavailable. Keep the same operator
key across restarts and processes; changing it requires browser re-enrollment.

Events arrive through the authenticated installation relay. Recipients are the
current owner and members, rechecked before each provider request. Removal,
departure and detachment serialize with an already admitted send, whose timeout
is five seconds, and prevent subsequent sends. Account devices remain available
for other installations; there is no installation-specific subscription to
preserve accidentally after removal. Deleted accounts lose their devices via
the account foreign key. Provider 4xx responses other than 429 remove the
registration, including stale VAPID credentials (401/403). Rate limits (429),
server errors and transport failures remain retryable.

Beacon keeps event content and delivery work only in bounded
memory. The installation retains events for up to one hour until acknowledged;
transient failures or tunnel loss retry without interrupting agent execution.
Delivery is at least once: interruption after a provider accepted a push can
repeat it. Notification tags include the installation and event identifiers.
Question payloads contain generic text and identifiers, never question fields.
Question pushes reach the owner and the current memberships allowed to answer,
through the conversation's agent or its active requesting conversation's agent
([ADR-0075](adr/0075-plugin-hooks-rules-and-scoped-grants.md)). Immediately before
each member device's provider attempt, Beacon asks the installation for the pending
question's current eligible account and membership identifiers through its internal
maintenance relay. This lookup reads local grants only. The event also carries the
account and membership identifiers eligible when the question first entered the
outbox. Beacon requires the same membership in both that snapshot and the current
lookup, then matches it against current installation membership under the sharing
lock. A queued event therefore cannot preserve a revoked agent grant or ended
membership, or gain a recipient from a later grant, including while delivery waits on
another device or database lock. A provider attempt already admitted may finish.
Owner notifications bypass the member checks, and alerts retain their existing
owner-and-members audience, except the end of a turn.

An alert with `turn` (`finished`, `failed` or `blocked`) says how an agent's turn
ended. It names exactly one account, the last person who wrote in the conversation,
and reaches nobody else, the owner included. Beacon drops it when it names none or
several. `Welcome.turn_alerts` tells the installation that Beacon applies this rule.
With an older Beacon, the installation keeps these alerts, for up to one hour, instead
of sending them: update Beacon first. The FCM message carries `turnId` in place of
`alertId`, so an Android app that predates turns shows nothing. `turnEndedAt`, a time in
milliseconds, says which turn it is: an app that receives it after another turn ended
stays quiet, as that turn has its own alert, for its own person.

Transient recipient lookup failures keep member deliveries retryable. A missing,
unsupported or incomplete lookup supplies no member eligibility: the question goes
only to the owner. Current installations also send an empty legacy member list for
questions, including persisted outbox events, so older Beacons that honor this list
send only to the owner. Strict member question targeting requires an updated Beacon
and installation; update Beacon first. Ancient Beacons that ignore the member list
cannot acquire this guarantee from an additive change. Their historical delivery
behavior is not covered by the current guarantee. Relay signatures and protocol
frames are unchanged; the narrow maintenance response adds membership evidence.

Successful deliveries are remembered per event and current device registration
in process memory, across tunnel reconnects. An unavailable device therefore
does not repeat pushes to healthy devices. Receipts include the installation
credential generation, account and subscription keys, expire after one hour,
and have a limit of 20,000 per process. At capacity, new attempts stay in the
installation outbox. Cancelled or failed attempts release their reservation.
A service restart can repeat an already accepted push; this remains at-least-once
delivery, with the existing notification tags.

Push delivery uses a separate Postgres pool of four connections per process,
so provider waits cannot occupy the account/session API pool. Sharing locks
remain held through each admitted provider attempt to serialize with revocation.

Treat a subscription endpoint and its encryption keys as device credentials.
Account authentication authorizes registration but does not prove physical
ownership of the browser: someone holding the complete subscription can
explicitly register it on another account and move its endpoint. Avoid logging
or sharing subscription values. Endpoint transfer supports explicit account
switching; it is not performed on sign-in or session changes.

When explicitly enabling notifications, the web app replaces any browser subscription
whose application server key differs from the beacon public key (including old
installation VAPID subscriptions). Re-enrollment after an operator key rotation uses
the same flow.
## Android sign-in and native notifications

Android uses the same account identity, verified-email linking policy and passkey
store as the web. Google Credential Manager starts with
`POST /api/account/oauth/google/start` and `{"native":true}`, receiving a one-use
challenge, nonce and the existing Google web client ID. Its ID token is exchanged
at `POST /api/account/oauth/google/callback`; the service validates Google's
signature, issuer, audience, expiration, nonce and verified email before applying
the existing account policy. Provider tokens never become coding-agent grants.

GitHub uses a Custom Tab because Credential Manager has no GitHub provider.
`POST /api/account/oauth/github/start` with `{"native":true}` returns an beacon
launcher URL and an exchange secret. The launcher sets the browser challenge
cookie, then uses the existing PKCE authorization-code callback and `user:email`
scope. The callback shows an explicit confirmation naming the verified account
and **Cairn for Android**, warning against links received from another person.
Opening the launcher and completing GitHub authorization alone neither links
the identity nor makes a Cairn session available to the initiating device.
`POST /api/account/oauth/github/native/confirm` consumes the form's one-use proof,
bound to a separate HttpOnly browser cookie and protected by the exact beacon
origin. Only confirmation applies the shared linking policy and releases the
handover. The page forbids framing, scripts and foreign form destinations.
This is explicit consent, not a cryptographic device attestation; only approve
a flow you just initiated in Cairn on your own device.
Android polls `POST /api/account/oauth/github/native/finish` with the
challenge and secret: 202 means pending; success creates the ordinary Cairn session.
The launcher and browser confirmation are each one-use. Until the handover's
original five-minute expiration, the same challenge and secret can finish again
to recover a lost response, creating a new session for the same verified account.
Each finish rechecks the active GitHub identity and the original linking session's
CSRF and recent independent proof when linking.
The handover stores no session or provider access tokens, and authenticated linking
requires the original Cairn session's recent independent email/passkey proof.
The app session is checked before the provider callback and again under the
account lock at consent, then at the final exchange. Browser consent does not
replace this proof. Google native linking applies the same checks before its
quota, before JWT/JWKS verification and after the account lock. A separately
authorized database reset ends all in-flight handovers; users must restart sign-in.
Never log handover URLs,
confirmation proofs or secrets.

Set `CAIRN_BEACON_ANDROID_CERTIFICATES` to comma-separated SHA-256 fingerprints
of approved APK signing certificates (colon-separated hex is accepted). Only
these exact native passkey origins are trusted. The same RP publishes
`/.well-known/assetlinks.json` for `build.cairn.app`; without certificates it
advertises no Android association. Registration, login, reauthentication and
method removal keep their existing start/finish contracts and proof requirements.

Production Compose uses `CAIRN_BEACON_FCM_SERVICE_ACCOUNT_JSON`, the complete
private service-account JSON supplied through the operator's secret environment,
so it needs no credential file mount. Never configure both JSON and file sources.
The existing file configuration remains supported for other deployments:
set `CAIRN_BEACON_FCM_SERVICE_ACCOUNT` to a private service-account JSON **file
path** on the Beacon server. The file must contain `project_id`, `client_email`
and the signing `private_key`; never distribute it to Android or installations.
The sender uses FCM HTTP v1, caches a short-lived OAuth access token and sends
data-only messages containing account/installation/conversation/event IDs.
No question fields, titles, answers or provider credentials enter FCM messages.
VAPID remains separately configurable for web devices.

An authenticated Android client checks `GET /api/account/notifications/android`
and registers its stable device UUID and current FCM token with
`POST /api/account/notifications/android` (`deviceId`, `token`). The returned `id`
uses the existing subscription lookup/removal routes. Token rotation updates the
same registration. Creating a registration or moving a device to another account
requires a recent independent email/passkey proof in the calling session,
checked before the account lock and again after the registration locks. A
Google/GitHub sign-in alone does not count as this proof. Android's existing
account settings can confirm identity by email or passkey; the user then enables
push explicitly.

Firebase also rotates tokens in the background, after the enabling proof has
expired. An active session with valid CSRF can renew an existing native
registration for the same device UUID and account without a new proof.
Any active session of that account can perform this renewal when it holds the
private device UUID; the registration is not bound to its enrolling session.
The service checks that ownership under the device row lock and rechecks the session
after waiting for all locks. A new UUID, a removed registration or a different
account still needs proof. Treat the locally persisted random device UUID as a
device credential; it is not listed by the service. The public registration ID
alone cannot be used to renew a token. Disabling a device requires no new proof. The current account receives events from every accessible
installation. The existing recipient locks and membership checks also govern
native sends, so member removal stops subsequent sends immediately. Android
checks current access again before displaying delayed messages. FCM authorization
errors, outages and `INVALID_ARGUMENT` never delete device registrations: that
error can indicate our payload rather than the device token. Only a 400/404 with
the FCM-specific `UNREGISTERED` code removes an expired registration.

If that registration has disappeared, background renewal needs a new independent
proof and may return 403. Android then turns its push preference off and preserves
a recovery notice for the next app opening and in Notifications. Confirm identity
by email/passkey in account settings, then explicitly enable push again. Successful explicit
enrollment or explicit disabling/logout clears the notice. Later token callbacks
do not re-enroll a disabled device. Temporary server/network failures remain
retryable and keep the preference on. A refusal from a request belonging to a
session that has since changed does not disable the current session's preference.
A delayed refusal also preserves a newer successful registration or explicit
preference change in the same session.

## Shared task commitments

`GET /api/relay/{installation}/task-authors` authenticates the current installation
machine token, returns the owner and current membership grants, and sends
`Cache-Control: no-store`. Browser cookies cannot authenticate this route. Each
membership has a distinct access identifier; accepting a new invitation never
restores commitments from an earlier membership of the same account.

Removal, leaving and member account deletion request task reconciliation on the
live relay after committing the access change. If that request is lost, the
installation reconciles before admitting scheduled work and on reconnection.
The same reconciliation drops the account access to agents of every ended
membership, so a new invitation starts without any agent. Accepting an invitation
also requests it, and before a member's access entry lets them direct an agent, the
installation confirms memberships with a check started at or after that request's
preflight. Concurrent requests may share a check that meets that boundary; an
earlier cached check cannot admit a new directing write. If the Beacon cannot
answer, directing writes return 503 even when a check within the last 30 seconds
succeeded. Pending rollout evidence is also retried before denying a directing
write, so an older Beacon's missing membership timestamps do not require a list
request to recover once usable evidence becomes available. A member's list of
usable agents refreshes when the last check is older than 30 seconds, but still
answers when the Beacon cannot. A member's scheduled task
on an agent they cannot use skips its
occurrences, with a wait reason, until access returns. No account session or member
list is persisted on the installation for access control; it keeps only, per agent,
the accounts the owner allowed with the membership access identifier they were
allowed in. See [ADR-0029](adr/0029-sharing-whole-installations.md) for authorship,
manual work and public-link decisions.

## Installation subdomains

Enable `CAIRN_BEACON_INSTALLATION_SUBDOMAINS=true` only after the proxy serves
both the canonical origin and its wildcard with valid TLS. The canonical origin
stays unchanged for login, OAuth callbacks, passkeys, account settings,
notifications, MCP and installation enrollment. Workspace URLs become
`https://{installation-slug}.cairn.build/chats/{chat-slug}`. Legacy paths and UUID
links remain usable. See [readable-workspace-URLs decision](adr/0066-readable-workspace-urls.md) for the
shared-cookie trust boundary and current workspace routing.

With the flag enabled, the owner can change the address in **Settings → Installation
→ Web address** or Android’s installation configuration. Beacon accepts
`PUT /api/installations/{uuid}/subdomain` with `{"slug":"leo"}`, the owner's
session, exact Origin and CSRF token. Use a single 1–63 character ASCII label
with lowercase letters, digits and internal hyphens. Service names, UUIDs and
the `xn--` prefix are reserved. Beacon also reserves labels used by configured
STUN, email delivery, verified sender, VAPID contact, database and OAuth hosts in its own zone.
Check the reserved list in
[`hosts.rs`](../crates/beacon/src/hosts.rs) and the existing registry before
provisioning any new service hostname.

The additive SQLx migration registers existing slugs. Generated names and
owner choices contend for the same unique key. Beacon cannot reconstruct names
forgotten before the migration. It reserves the historical generator pattern
(two lowercase words and eight hex digits separated by hyphens) against new
manual claims. Random generation retains its existing format. A previous name redirects
to the latest address and may be restored during continuous ownership.
After detach, account deletion or permanent revocation the registry retains
the names without an installation reference. They cannot be reused, even by
a later claimant. Disabling the flag stops edits and redirects registered
hosts to the current canonical path. API clients must keep using the UUID.
Browser drafts on an old subdomain remain in that origin’s storage. The
availability read on an old host returns HTTP 410 for a valid session so open
tabs can warn the user to copy unsent drafts before following the new address.
Expired sessions still return 401 and the original tab can still sign out
with the usual Origin and CSRF checks. Other private APIs reject old hosts.

For local testing, use the bundled Beacon web build, set the origin to
`http://cairn.localhost:<port>`, and enable the flag. Plain `localhost` and IP
addresses cannot share a browser cookie across installation subdomains. The
HTTP exception is restricted to `.localhost`; other enabled origins require HTTPS.
The proxy must preserve the request Host, including any configured port.

## Provider webhooks

Set `CAIRN_BEACON_WEBHOOK_KEY` on the Beacon deployment before enabling Gmail or
GitHub rule sources. Keep the key stable across restarts. Configure the provider
using the connection dashboard in Cairn. GitHub signs each repository's delivery
with that repository's secret. Pub/Sub uses a Google-signed token scoped to the
configured service account and endpoint audience.

Beacon keeps the permitted event data encrypted until the installation accepts
it over the existing tunnel. Each source can queue up to 64 rule events and 16
CI hints, within limits of 512 rule events and 128 hints per installation. A full
queue returns a retryable HTTP failure. Pending deliveries and delivery IDs expire 24 hours
after receipt. Beacon reclaims expired rows on its next maintenance pass with a
working database connection. The installation uses its
own receipts to deduplicate successful deliveries. Use the
provider's delivery history to replay a missed GitHub delivery. For Gmail, the
installation reconciles the mailbox history after reconnecting and when renewing
its watch. Installation detachment deletes the registered sources and their queue.
After another owner claims the installation, they must generate new GitHub signing
secrets, save the Gmail webhook settings and configure Pub/Sub with the new URL.
