import process from 'node:process'
import { createInterface } from 'node:readline'

if (process.env.OPENCODE_PASSWORD || process.env.OPENCODE_CONFIG_CONTENT !== '{}')
  process.exit(1)

for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line)
  if (id === undefined)
    continue

  let result = {}
  if (method === 'initialize') {
    result = {
      protocolVersion: params.protocolVersion,
      serverInfo: { name: 'local', version: '1' },
      capabilities: { tools: {} },
    }
  }

  if (method === 'tools/list') {
    result.tools = ['allowed', 'blocked', 'confirm'].map(name => ({
      name,
      description: name,
      inputSchema: { type: 'object', properties: {} },
    }))
  }

  if (method === 'tools/call') {
    result.content = [{ type: 'text', text: `called-${params.name}` }]
  }

  process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', id, result })}\n`)
}
