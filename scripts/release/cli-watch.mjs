import process from 'node:process'
import { newer } from './cli-updates.mjs'
import { collect } from './cli-watch-sources.mjs'

const adapters = {
  claude: {
    verify: 'Replay headless resume, permission prompts and MCP deny rules through claude_process. Check for lost history and unexpected tool calls.',
    signal: /permissions?|sandbox|deny\b/i,
    simplify: 'Compare native permission rules with claude_process settings. Could native parameter filters simplify MCP permission checks while preserving every denial?',
  },
  codex: {
    verify: 'Exercise app-server approvals and thread resume in native_plan_turns. Verify that plan writes fail and the next normal turn can write.',
    signal: /sandbox|read.only|plan mode/i,
    simplify: 'Probe whether app-server now restores sandbox policy after a plan. Retire the afterPlan override only if resumed threads and subagents pass the same boundary tests.',
  },
  opencode: {
    verify: 'Check the package binary, HTTP session and event routes, provider catalog and two-way saved session compatibility in tests/opencode.rs.',
    signal: /provider|catalog|quota/i,
    simplify: 'Compare native provider metadata with opencode_runtime catalog assembly. Can one catalog read replace per-provider work without mixing account credentials?',
  },
  antigravity: {
    verify: 'Run tests/antigravity.rs against the manifest binary. Compare ACP and stream-json for hook denials, sandbox rules and interrupted turns.',
    signal: /\bacp\b.+(?:permission|sandbox|deny)|(?:permission|sandbox|deny).+\bacp\b/i,
    simplify: 'Probe ACP enforcement of saved restrictions. Consider narrowing the stream-json fallback only after deny, sandbox and interrupted-resume tests pass.',
  },
}

// Keep quoted material inert even in a GitHub summary. Only locally constructed
// links and validated versions are rendered outside inline code.
function excerpt(text) {
  const clean = text
    .replace(/https?:\/\/\S+/gi, '…')
    .replace(/[\p{C}\p{Z}`<>@]/gu, ' ')
    .replace(/[[\]\\]/g, ' ')
    .replaceAll('::', ' ')
    .replaceAll('**', '')
    .replace(/\s+/g, ' ')
    .trim()
  return clean.length > 200 ? `${clean.slice(0, 199)}…` : clean
}

function highlights(id, body) {
  const topics = /\b(?:acp|mcp|app-server|stream-json|headless|sdk|api|protocol|hooks?|auth|oauth|providers?|models?|catalog|usage|quota|rate.limit|threads?|sessions?|resume|events?|tools?|permissions?|sandbox|approval|subagents?|plan mode)\b/i
  const picks = new Map()
  let heading = ''
  let skip = false
  for (const raw of body.split('\n', 2000)) {
    const line = raw.slice(0, 2048).trim()
    if (/^#{1,5} |^\*\*[^*]+:\*\*$/.test(line)) {
      heading = line
      if (line.startsWith('### ') && id === 'opencode')
        skip = /^### (?:Highlights|Desktop|Web|TUI|Terminal)\b/i.test(line)
      if (id === 'codex' && /^## Changelog/i.test(line))
        break
      continue
    }

    if (skip || !/^[-*+]\s/.test(line))
      continue

    const text = excerpt(line.slice(2).split(' ([#', 1)[0])
    if (!text)
      continue
    const breaking = /breaking|incompatible|migration required/i.test(heading)
      || /\b(?:breaking changes?|backwards? incompatible|no longer supports?|deprecat(?:e|ed|ing|ion))\b|^(?:remove[sd]?|drop(?:s|ped)? support|rename[sd]?)\b/i.test(text)
    if (!breaking && !topics.test(text))
      continue

    const boundary = /sandbox|permission|approval|deny|hook|read.only/i.test(text)
    const capability = /new features|capabilities/i.test(heading) || /^(?:add|support|allow|introduce|extend|enable|include|expose|accept|compress)\w*\b/i.test(text)
    const category = breaking ? 'Breaking change candidate' : capability ? 'New capability' : boundary ? 'Permission change' : 'Adapter change'
    if (!picks.has(category))
      picks.set(category, text)

    if (adapters[id].signal.test(text) && ![...picks.values()].some(value => adapters[id].signal.test(value)))
      picks.set('Simplification lead', text)
  }

  return picks
}

function comparison(left, right) {
  if (!left || !right)
    return 'unknown'
  if (left === right)
    return 'same'
  return newer(left, right) ? 'newer' : 'older'
}

function engineReport({
  engine,
  channels,
  served,
  id,
  releases,
}, tickets, errors) {
  const { name, minimum } = engine
  const [selected, ...others] = channels
  const current = selected.version
  const latest = id === 'opencode'
    ? channels.find(source => source.label === '@opencode/cli@latest')
    : channels.find(source => source.label.endsWith('@latest')) ?? selected
  const adapter = adapters[id]
  const lines = [`## ${name}`, '']

  const checks = []
  let priority = 2

  function ticket(priority, action) {
    tickets.push({ priority, text: `[**${name}**](#${name.toLowerCase().replaceAll(' ', '-')}) — ${action}` })
  }

  lines.push(`- Served **${served ?? 'unknown'}**. Build policy [${selected.label}](${selected.url}) **${current ?? 'unknown'}** (vs served — ${comparison(current, served)}).`)
  for (const other of others)
    lines.push(`- [${other.label}](${other.url}) **${other.version ?? 'unknown'}** (vs build — ${comparison(other.version, current)}).`)

  if (id === 'claude' && engine.channel === 'stable')
    lines.push('- Stable is intentional. Treat latest as advance notice only. See [Anthropic’s channels](https://code.claude.com/docs/en/setup#configure-release-channel).')
  if (id === 'opencode')
    lines.push('- [OpenCode v2](https://opencode.ai/docs/) uses `@opencode/cli`. The legacy `opencode-ai` tag tracks a different package.')

  const migration = id === 'opencode' && engine.package !== '@opencode/cli'
  const major = served && current && current.split('.')[0] !== served.split('.')[0]
  if (minimum && current && newer(minimum, current)) {
    lines.push(`- **Blocked** — below adapter minimum ${minimum}.`)
    priority = 1
    checks.push(`Restore a supported build channel (minimum ${minimum}).`)
  }
  else if (migration || major) {
    lines.push('- **Potential breaking change** — package or major version transition.')
    priority = 1
    checks.push(migration ? 'Qualify the v2 package migration.' : 'Qualify the major version transition.')
  }
  else if (served && current && served !== current) {
    priority = newer(served, current) ? 1 : 2
    checks.push(`Qualify ${served} → ${current}.`)
  }

  const [head] = releases
  if (head && latest?.version && head.version !== latest.version) {
    lines.push(`- **Coverage gap** — published notes ${head.version} are ${comparison(head.version, latest.version)} than ${latest.label} ${latest.version}. Verify the exact release separately.`)
    checks.push(`Check the notes gap for ${latest.version}.`)
  }

  const selectedNotes = releases.find(release => release.version === current)
  if (head && id === 'claude' && current && !selectedNotes) {
    lines.push(`- **Coverage gap** — no build notes for ${current} in the last 32 releases.`)
    checks.push(`Locate the release notes for ${current}.`)
  }

  let affected = false
  let simplify = false
  for (const release of new Set([head, selectedNotes].filter(Boolean))) {
    const picks = highlights(id, release.body)
    const label = release.version === current ? 'build channel' : 'upstream'
    lines.push('', `[Release notes ${release.version}](${release.link}) (${label})`, '')
    if (!picks.size) {
      lines.push('- No matching adapter changes found. Check the linked release manually.')
      if (!/^[ \t]*[-*+][ \t]+\S/m.test(release.body))
        errors.push(`${name} ${release.version} — unrecognized release notes`)
    }

    for (const [kind, text] of picks) {
      lines.push(`- **${kind}** — \`${text}\``)
      if (adapter.signal.test(text))
        simplify = true
    }

    if (picks.has('Breaking change candidate')) {
      if (release.version === current)
        priority = 1
      checks.push(`Check the breaking change candidate in ${release.version}.`)
    }

    affected ||= picks.size > 0
  }

  if (affected && !checks.length)
    checks.push('Check the highlighted changes.')
  if (checks.length)
    ticket(priority, `${checks.join(' ')} ${adapter.verify}`)
  if (simplify)
    ticket(3, `**Possible Cairn simplification** — ${adapter.simplify}`)

  return lines.join('\n')
}

export async function watch(options) {
  const { rows, errors, production } = await collect(options)
  const tickets = []
  const sections = rows.map(row => engineReport(row, tickets, errors))
  const lines = [
    `# Cairn engine watch · ${new Date().toISOString().slice(0, 10)} UTC`,
    '',
    `[Served installation](${production}) vs current build policy and official releases. Selected notes are untrusted excerpts. Verify candidates against the linked sources before acting.`,
    '',
  ]
  if (errors.length)
    lines.push('## Incomplete sources', '', ...errors.map(error => `- ${error}`), '')

  lines.push('## Suggested tickets', '', 'P1 checks compatibility risks first. P2 covers qualification and evidence gaps. P3 explores simplifications. No tickets were filed.', '')
  for (const { priority, text } of tickets.sort((a, b) => a.priority - b.priority))
    lines.push(`- **P${priority}** ${text}`)
  lines.push('', sections.join('\n\n'), '')
  return { markdown: lines.join('\n'), incomplete: errors.length > 0 }
}

if (import.meta.main) {
  const report = await watch()
  process.stdout.write(report.markdown)
  if (report.incomplete)
    process.exitCode = 1
}
