# Readable slugs for installations and conversations

Date: 2026-10-12.

New UI URLs use a stored slug, for example `/installations/quiet-cedar-1234abcd/chats/bright-otter-5678abcd`. A generated slug combines an adjective, a noun, and eight random hexadecimal characters. A unique constraint and regeneration on collision guarantee uniqueness: global for installations, and local to each installation for conversations. Renaming an item does not change its slug. New conversations receive their slug at creation; existing conversation records are not backfilled.

UUIDs remain the identifiers for data and authorization. Beacon resolves an installation's slug only among installations accessible to the account, then uses its UUID for the relay and direct connection. Old installation links redirect to the slug while preserving the path, query, and fragment. The installation resolves conversation slugs via an index; UUID access remains accepted. Drafts and conversation selection remain keyed by UUID. Only the installation slug may be changed, under the rules below. Knowing a slug grants no additional access.

Conversation slugs stay stored inside the installation, in accordance with ADR-0028. Beacon receives no new conversation history.

## Owner-chosen address (2026-12-11)

When subdomains are enabled, the owner can replace the installation slug in web or Android settings. This decision amends the initial immutability rule. Beacon checks the owner's session, the exact origin, and the CSRF token just as for the display name. An MCP authorization or an agent's installation access does not confer this account authority.

The slug is a single ASCII DNS label of 1 to 63 characters, lowercase, with digits and internal hyphens allowed. Beacon rejects the Punycode prefix, UUIDs ambiguous with old paths, and names reserved for the service. Generated, chosen, and retired slugs share the same global registry. Each old slug redirects directly to the current slug, even after multiple changes. The temporary HTTP redirect preserves path and query and lets the browser carry over the fragment. Only read navigations are redirected. An API never replays a write on another host.

From the migration onward, a name is never returned to circulation. Previously deleted names are unknown. The historical format therefore remains reserved for random generation and restoring registered addresses. While the claim remains uninterrupted, the owner can restore an old address. Upon unclaiming, account deletion, or permanent revocation, all of those addresses stop responding and remain reserved, with no reference to the account. Any new claim receives a new slug. The cost of the permanent registry avoids handing bookmarks, shared links, or browser storage from an old origin to the next holder of a name.

Changing the slug does not export local drafts between two subdomains. Transferring them would open the canonical-origin-scoped channel described below. Both apps warn the owner before the change.

## Subdomains

With `CAIRN_BEACON_INSTALLATION_SUBDOMAINS=true`, the UI uses `https://{slug}.cairn.build/chats/{conversation-slug}`. Each host serves the same Beacon app; installation machines stay behind the relay and direct connection described in ADR-0033. This mode is disabled by default until DNS and the wildcard certificate are ready.

Beacon accepts only its canonical host and the registered slugs of claimed installations, with the expected port. On a subdomain, private APIs remain bound to that installation's UUID. Mutations require the request's exact origin and CSRF token; reads carrying an Origin header are also checked. A lookalike suffix, nested subdomain, or another installation fails this check.

The HttpOnly, Secure-on-HTTPS, SameSite=Lax session cookie is shared via `Domain=cairn.build`. This decision requires all subdomains of that domain to be trusted: **do not host or delegate user-controlled sites there**. Those hosts are not a security boundary for the shared cookie. Server-side authorization remains mandatory. Migration first clears the old host-scoped cookie, then reissues the same token with the remaining expiration; it does not create a session or renew proof of identity. The cookie name preserves the Android contract.

Sign-in, passkeys, OAuth callbacks, identity confirmations, account settings, and notifications remain on the canonical origin. Returning to an installation checks its membership in the account and the full origin. Install commands and MCP URLs continue to use that origin.

When opening an old link, an iframe limited to the canonical origin transfers that installation's drafts into a temporary localStorage mailbox on the target origin: WebKit does not preserve an iframe's sessionStorage after top-level navigation. A random identifier isolates each transfer and tabs; it appears briefly in the navigation query, then is stripped before routing. It contains neither drafts nor session identifiers. After checking the account and installation, the app restores the drafts into sessionStorage and deletes the mailbox. The mailbox expires after five minutes; expired mailboxes are purged on the next visit.

The exchange verifies source, origin, account, and installation; it preserves the original drafts and does not overwrite newer ones, including explicitly cleared drafts. Their content never passes through the backend. Theme and recently selected installation use non-sensitive preference cookies to cross origins.

Rolling back to disabled mode replaces the shared cookie with the host-scoped cookie without changing the server session. Old subdomain links redirect to canonical paths if DNS and the wildcard proxy remain in place. Drafts remain in their original browser storage.
