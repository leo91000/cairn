// Feed synthetic model responses on stdin. The report never echoes answer text.
import process from 'node:process'
import { text } from 'node:stream/consumers'
import interactive from '../../packages/interactive/reply.js'

const run = input => JSON.parse(interactive(JSON.stringify(input)))
const samples = JSON.parse(await text(process.stdin))
for (const sample of samples) {
  const {
    provider,
    answer,
    checks,
    tokens,
  } = sample
  const { parts } = run({ text: answer })
  const blocks = parts.filter(part => 'source' in part)
  const prose = parts.filter(part => 'text' in part).map(part => part.text).join(' ')
  const checksPassed = checks.filter(({ values, contains }) => {
    const source = blocks[0]?.source
    if (!source)
      return false
    const { valid, draft } = run({ source, values })
    return valid && draft.includes(contains)
  }).length
  const wantsControls = checks.length > 0
  console.log(JSON.stringify({
    provider,
    tokens,
    usefulFormat: wantsControls === (blocks.length > 0),
    firstPass: wantsControls === (blocks.length > 0) && blocks.every(b => !b.pending && !!run({ source: b.source }).nodes),
    fallback: sample.keywords.every(word => prose.toLowerCase().includes(word.toLowerCase())),
    scenarios: checks.length,
    checksPassed,
  }))
}
