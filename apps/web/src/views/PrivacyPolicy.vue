<script setup lang="ts">
import BrandWordmark from '../components/BrandWordmark.vue'
import ThemeControl from '../components/ThemeControl.vue'

// Public page: it renders from the document alone and never calls the account API.
// Each statement mirrors Beacon's schema, cleanup and providers; update it with them.
const records = [
  {
    name: 'Your Cairn account',
    what: 'Your verified email address and an account identifier.',
    why: 'To identify your account, send sign-in codes and receive invitations.',
    kept: 'Until you delete your account.',
  },
  {
    name: 'Sign-in methods',
    what: 'For Google or GitHub: the account identifier and email address they return. For passkeys: the public key, its identifier and the name you give it. Cairn has no passwords and keeps no Google or GitHub access token.',
    why: 'To recognise you when you sign in.',
    kept: 'Until you delete your account. A removed method keeps its identifier and label (the email address for email, Google and GitHub methods), without any credential.',
  },
  {
    name: 'Sign-ins in progress',
    what: 'Your email address with a hashed one-time code, or the temporary state of a Google, GitHub or passkey sign-in.',
    why: 'To complete the sign-in you started.',
    kept: '10 minutes for email codes, 5 minutes for other sign-ins. Expired entries are deleted every hour.',
  },
  {
    name: 'Sessions',
    what: 'A hashed session token, when it started, when you last confirmed your identity, and the device description your browser sends (its user agent). Beacon does not keep your IP address with a session.',
    why: 'To keep you signed in and let you review and revoke your sessions.',
    kept: '7 days, or less if you sign out or revoke the session. Expired sessions are deleted every hour.',
  },
  {
    name: 'Installations',
    what: 'For each installation claimed by your account: its name, identifier, hashed credentials, owner, creation date and whether it must be updated. Whether it is online is only kept in memory.',
    why: 'To connect you to the installations you own or have joined.',
    kept: 'Claim codes last 10 minutes. Detaching an installation keeps its record without an owner, so the machine can be claimed again. “Revoke and forget installation” deletes it.',
  },
  {
    name: 'Installation web addresses',
    what: 'The current and previous subdomains of your installation, including names you choose.',
    why: 'To open your installation, redirect old links and prevent anyone else from taking over an address.',
    kept: 'Names stay reserved permanently. When you detach or forget the installation or delete your account, redirects stop and the address registry removes its link to the installation. A detached installation keeps its last name and address until claimed again.',
  },
  {
    name: 'Members and invitations',
    what: 'The email address of each pending invitation, and which accounts are members of an installation and since when. Owners see the email addresses of members and invitees; invitees see the installation name and the owner’s email address.',
    why: 'To share an installation with the people its owner invites.',
    kept: 'Invitations expire after 7 days and are then deleted. Memberships last until the member leaves or is removed, the installation is detached or forgotten, or the account is deleted.',
  },
  {
    name: 'Notification devices',
    what: 'For Web Push, the push address and encryption keys supplied by your browser. For the Android app, its Firebase Cloud Messaging token.',
    why: 'To notify you when an agent asks a question or an installation sends an alert.',
    kept: 'Until you turn notifications off on that device, the push service reports that it is no longer valid, or you delete your account.',
  },
  {
    name: 'External app authorizations (MCP)',
    what: 'When an owner allows an external app to use an installation, or creates an access token for it: the app’s name and redirect addresses, the authorization label, its rights and its expiry. Tokens are stored hashed.',
    why: 'To let that app act on the installation within the rights granted.',
    kept: 'App authorizations last 30 days from their last renewal; access tokens created by an owner last 30 days. Expired ones are deleted every hour, and unused app registrations after 30 days.',
  },
  {
    name: 'Audit log',
    what: 'Changes to account and installation access: the action, the identifiers of the accounts and installation involved, and the date. It holds no email addresses, names, credentials or request content.',
    why: 'To let you review access changes to your account and installations.',
    kept: '90 days, then deleted.',
  },
  {
    name: 'Abuse protection',
    what: 'Request counters keyed by an IP address (the full IPv4 address, or the /64 prefix of an IPv6 address), an account identifier or a hash of an email address.',
    why: 'To limit repeated sign-in attempts, emails and other abuse.',
    kept: 'Deleted one day after the counter’s window ends. Windows last from one minute to one day.',
  },
]

const providers = [
  {
    name: 'Resend',
    use: 'Sends sign-in code and invitation emails. It receives the recipient’s address and the email content: the code, or the installation name and a link to Cairn.',
  },
  {
    name: 'Google',
    use: 'Sign in with Google, only if you choose it. Cairn requests the openid and email scopes. It uses only your Google account identifier, your email address, whether Google has verified it and, for Google Workspace accounts, the domain, used only to check the address; nothing else from your Google profile is kept. Google also delivers Android notifications through Firebase Cloud Messaging; these messages contain only identifiers, no text.',
  },
  {
    name: 'GitHub',
    use: 'Sign in with GitHub, only if you choose it. Cairn requests only the user:email scope, never access to your repositories. It reads your GitHub user identifier and verified primary email address, then revokes the access token immediately.',
  },
  {
    name: 'Your browser’s push service',
    use: 'Delivers Web Push notifications (Google, Mozilla, Apple or Microsoft, depending on your browser). The content is encrypted for your browser: a fixed message when an agent asks a question, or the title and text of an alert sent by your installation.',
  },
  {
    name: 'Cloudflare',
    use: 'Hosts the DNS records of cairn.build. Traffic to Beacon does not pass through Cloudflare.',
  },
  {
    name: 'Scaleway',
    use: 'Hosts Beacon’s dedicated server in France.',
  },
  {
    name: 'PostHog',
    use: 'Provides product analytics when configured on Beacon (EU cloud by default, proxied through Beacon’s first-party endpoint). Receives explicit usage events and screen categories linked to your Cairn account identifier and email address. Never receives conversation content, prompts, titles, repository names or secrets, and loads no third-party scripts or session recordings.',
  },
]

const cookies = [
  { name: 'cairn_session', use: 'Keeps you signed in.', kept: '7 days' },
  { name: 'cairn_oauth, cairn_oauth_<state>, cairn_passkey, cairn_native_confirmation', use: 'Tie a sign-in in progress to your browser.', kept: '5 minutes' },
  { name: 'cairn_theme', use: 'Shares your appearance choice across installation subdomains.', kept: '1 year' },
  { name: 'cairn_installation_<account>', use: 'Remembers the last installation you opened for this account across installation subdomains.', kept: '1 year' },
  { name: 'cairn_draft_generation_<account>', use: 'Stores a timestamp so Cairn can ignore drafts from before you signed out. The cookie contains no draft text.', kept: '1 year' },
  { name: 'cairn_performance_upload', use: 'Remembers whether this browser sends performance diagnostics, shared across Cairn installation subdomains. The same boolean preference is kept in local storage; reports are not.', kept: '1 year for the cookie; local storage until cleared' },
  { name: 'cairn_analytics', use: 'Remembers whether this browser shares PostHog product analytics, shared across Cairn installation subdomains and read by Beacon to honor opt-out on server events. The same boolean preference is kept in local storage.', kept: '1 year for the cookie; local storage until cleared' },
]
</script>

<template>
  <main class="min-h-dvh bg-table p-2.5 text-ink phone:p-0">
    <div class="flex items-center justify-between gap-4 px-6 pt-2 pb-4.5 phone:px-4 phone:pt-4">
      <a href="/" class="rounded-md">
        <BrandWordmark />
      </a>
      <ThemeControl compact />
    </div>
    <article class="rounded-[22px] bg-canvas px-6 py-14 text-[15px] phone:rounded-b-none phone:px-4 phone:py-8">
      <div class="mx-auto max-w-170 break-words">
        <h1 class="text-[40px]! leading-tight! font-extrabold! tracking-[-0.04em]! phone:text-[30px]!">
          Privacy Policy
        </h1>
        <p class="mt-2 text-sm text-muted">
          Last updated <time datetime="2026-12-26">December 26, 2026</time>
        </p>

        <section aria-labelledby="privacy-who" class="mt-8 grid gap-3">
          <h2 id="privacy-who" class="text-[20px]! font-bold!">
            Who we are
          </h2>
          <p>
            Cairn lets you run coding agents on your own machines and follow their work from the web and the mobile app.
            Beacon is the Cairn service hosted at cairn.build: it provides Cairn accounts, the interface and access to your installations.
            This policy describes the personal data Beacon handles and why.
          </p>
          <p>
            Beacon is operated by Léo Coletta. For any question or request about your data, write to
            <a class="text-accent underline underline-offset-2" href="mailto:privacy@cairn.build">privacy@cairn.build</a>.
          </p>
        </section>

        <section aria-labelledby="privacy-performance" class="mt-10 grid gap-3">
          <h2 id="privacy-performance" class="text-[20px]! font-bold!">
            Performance diagnostics
          </h2>
          <p>
            The web and Android apps send technical performance reports to Beacon by default while you are signed in and the app is in the foreground.
            You can turn sending off in performance settings and inspect, copy or reset the local report.
            Reports are linked to your Cairn account, kept for 14 days and deleted when your account is deleted.
            Turning sending off stops future reports; it does not delete reports already received.
          </p>
          <p>
            Reports contain aggregated durations and fixed screen categories, connection type and client build information.
            Android includes phone model, Android version, Java memory and frame timings; web includes browser family,
            API delays, failures and pending counts, JSON/Markdown timings and browser responsiveness measurements.
            They contain no conversation content, conversation or installation identifiers, URLs, email addresses, cookies, tokens, exceptions or stack traces.
            Only your own reports are available through your account; the operator can analyze them to investigate slow behavior.
          </p>
        </section>

        <section aria-labelledby="privacy-analytics" class="mt-10 grid gap-3">
          <h2 id="privacy-analytics" class="text-[20px]! font-bold!">
            Product analytics
          </h2>
          <p>
            When configured on Beacon, the web app, Android app and Beacon send explicit product usage events to PostHog through Beacon’s first-party endpoint (without loading third-party scripts, autocapture or session recording).
            Events are linked to your Cairn account identifier and email address so we can understand feature usage and improve Cairn.
          </p>
          <p>
            Events record fixed screen names and structured actions (such as creating a conversation, configuring an agent or switching transport route) with non-sensitive metadata like counts, flags and provider names.
            They never include conversation content, prompts, titles, repository names, raw URLs with conversation or installation identifiers, or secrets.
            You can turn product analytics off at any time in your settings on web and Android; turning it off stops future client and Beacon events from that device.
          </p>
        </section>

        <section aria-labelledby="privacy-installation" class="mt-10 grid gap-3">
          <h2 id="privacy-installation" class="text-[20px]! font-bold!">
            What stays on your installation
          </h2>
          <p>
            An installation is the part of Cairn you deploy on your own machines.
            Your conversations, projects, files, coding-agent accounts and secrets are stored there, not on Beacon. When you are a member of an installation shared with you, they are stored on its owner’s machines.
          </p>
          <ul class="grid list-disc gap-2 pl-5">
            <li>
              <strong>Direct connection.</strong> When your network allows it, your device and your installation exchange data directly, without passing through Beacon.
              Beacon only puts them in touch: it passes on a short-lived authorization and the connection parameters, including network addresses, but never conversation content.
            </li>
            <li>
              <strong>Relay.</strong> When a direct connection is not possible, Beacon relays the exchange between your device and your installation.
              Relayed content passes through Beacon’s memory on its way; Beacon does not store it or write it to its logs.
            </li>
            <li>
              <strong>Your machines.</strong> A machine you add to your installation without a manager address is put in touch with it the same way and connects to it directly when the networks allow it.
              Otherwise Beacon relays their exchanges, including conversation disks, encrypted end to end to your installation: Beacon cannot read them and does not store them.
            </li>
          </ul>
        </section>

        <section aria-labelledby="privacy-stored" class="mt-10 grid gap-3">
          <h2 id="privacy-stored" class="text-[20px]! font-bold!">
            What Beacon stores
          </h2>
          <p>Beacon keeps the following in its database. Each item lists what is stored, why, and for how long.</p>
          <dl class="grid gap-4">
            <div v-for="record in records" :key="record.name" class="grid gap-1.5 rounded-[20px] border border-line bg-surface p-5 phone:p-4">
              <dt class="font-semibold">
                {{ record.name }}
              </dt>
              <dd class="grid gap-1.5 text-sm">
                <p>{{ record.what }}</p>
                <p><span class="text-muted">Purpose: </span>{{ record.why }}</p>
                <p><span class="text-muted">Retention: </span>{{ record.kept }}</p>
              </dd>
            </div>
          </dl>
          <p>
            Beacon does not write IP addresses, email addresses or request content to its application logs.
            The reverse proxy in front of Beacon does not keep access logs.
            Database backups taken before Beacon updates may still contain deleted data until those backups are removed.
          </p>
        </section>

        <section aria-labelledby="privacy-cookies" class="mt-10 grid gap-3">
          <h2 id="privacy-cookies" class="text-[20px]! font-bold!">
            Cookies and browser storage
          </h2>
          <p>
            Cairn uses first-party cookies. Scripts cannot read Beacon’s session and sign-in cookies.
            Cairn’s scripts can read the cookies for preferences and draft cleanup.
            When installations use separate subdomains, they share these settings with Beacon.
          </p>
          <ul class="grid list-disc gap-2 pl-5">
            <li v-for="cookie in cookies" :key="cookie.name">
              <code>{{ cookie.name }}</code>: {{ cookie.use }} Lasts {{ cookie.kept }}.
            </li>
          </ul>
          <p>
            There are no advertising cookies, and the Cairn interface loads no third-party scripts.
            When product analytics are enabled, PostHog stores its device identifier in your browser’s local storage rather than a cookie and sends events only through Beacon’s first-party endpoint.
            The interface also keeps preferences, such as your appearance choice and the last installation you opened, and some cached data in your browser’s storage on your device.
          </p>
        </section>

        <section aria-labelledby="privacy-providers" class="mt-10 grid gap-3">
          <h2 id="privacy-providers" class="text-[20px]! font-bold!">
            Service providers
          </h2>
          <p>Beacon uses these providers to run the service:</p>
          <ul class="grid list-disc gap-2 pl-5">
            <li v-for="provider in providers" :key="provider.name">
              <strong>{{ provider.name }}.</strong> {{ provider.use }}
            </li>
          </ul>
          <p>Beacon and its database run on a dedicated server rented from Scaleway in France, operated by Léo Coletta. Personal data is not sold or used for advertising.</p>
        </section>

        <section aria-labelledby="privacy-google" class="mt-10 grid gap-3">
          <h2 id="privacy-google" class="text-[20px]! font-bold!">
            Google user data
          </h2>
          <p>
            Cairn’s use and transfer of information received from Google APIs adheres to the
            <a class="text-accent underline underline-offset-2" href="https://developers.google.com/terms/api-services-user-data-policy" rel="noopener noreferrer">Google API Services User Data Policy</a>,
            including the Limited Use requirements.
          </p>
          <p>
            From Google Sign-In, Cairn uses your Google account identifier and email address. It uses them only to sign you in to your Cairn account and to identify that account, as described above.
            They are not sold, not used for advertising, and not transferred to others except as this policy describes, for example when owners of installations you join see your email address.
          </p>
        </section>

        <section aria-labelledby="privacy-rights" class="mt-10 grid gap-3">
          <h2 id="privacy-rights" class="text-[20px]! font-bold!">
            Your choices
          </h2>
          <ul class="grid list-disc gap-2 pl-5">
            <li>Your account settings show your email address, sign-in methods, where you are signed in and your access history. You can remove sign-in methods, sign out devices and turn notifications off there.</li>
            <li>
              <strong>Delete your account</strong> with Delete account in your account settings. Deletion removes your account, sign-in methods, sessions, notification devices, memberships, external app authorizations and pending invitations to your address.
              Installations you own become unclaimed: their data stays on their machines and Beacon keeps their record so they can be claimed again.
              Audit entries that mention your account identifier remain until their 90 days are over, and abuse-protection counters for about two days.
            </li>
            <li>
              For a copy of your data or any other request, write to
              <a class="text-accent underline underline-offset-2" href="mailto:privacy@cairn.build">privacy@cairn.build</a>.
            </li>
          </ul>
        </section>

        <section aria-labelledby="privacy-legal" class="mt-10 grid gap-3">
          <h2 id="privacy-legal" class="text-[20px]! font-bold!">
            Legal basis and your rights
          </h2>
          <p>
            The controller of the personal data described here is Léo Coletta, who can be reached at
            <a class="text-accent underline underline-offset-2" href="mailto:privacy@cairn.build">privacy@cairn.build</a>.
            Beacon relies on two legal bases under the GDPR:
          </p>
          <ul class="grid list-disc gap-2 pl-5">
            <li>
              <strong>Providing the service you ask for</strong> (contract): your account, sign-in, sessions, installations, members and invitations, the notifications you turn on, external app authorizations, and sign-in and invitation emails.
            </li>
            <li>
              <strong>Legitimate interest in keeping the service secure</strong>: abuse protection and the audit log.
            </li>
          </ul>
          <p>
            You have the right to access, correct and erase your personal data, to restrict or object to its processing, and to receive it in a portable format.
            To exercise these rights, write to
            <a class="text-accent underline underline-offset-2" href="mailto:privacy@cairn.build">privacy@cairn.build</a>.
            Account deletion remains available in your account settings.
          </p>
          <p>
            You also have the right to lodge a complaint with the CNIL, the French data protection authority
            (<a class="text-accent underline underline-offset-2" href="https://www.cnil.fr" rel="noopener noreferrer">https://www.cnil.fr</a>).
          </p>
        </section>

        <section aria-labelledby="privacy-changes" class="mt-10 grid gap-3">
          <h2 id="privacy-changes" class="text-[20px]! font-bold!">
            Changes
          </h2>
          <p>When Beacon’s handling of personal data changes, this page and its date are updated.</p>
        </section>
      </div>
    </article>
  </main>
</template>
