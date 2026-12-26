#!/usr/bin/env python3
"""Checks the macOS release files as a node does before it installs them."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

REPOSITORY = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('macos_host', REPOSITORY / 'deploy/nodes/macos-host.py')
host = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(host)


def check_browser(directory, work):
    """Opens a page in the installed Google Chrome through the shipped driver."""
    requests = [
        dict(method='initialize', params=dict(protocolVersion='2025-06-18', capabilities={}, clientInfo=dict(name='test', version='1'))),
        dict(method='tools/call', params=dict(name='browser_navigate', arguments=dict(url='https://example.com/'))),
        dict(method='tools/call', params=dict(name='browser_evaluate', arguments=dict(expression='6 * 7'))),
    ]
    script = '''
import { createHandler } from './mcp-server.mjs'
import { BrowserSession } from './lib/session.mjs'
const handler = createHandler(new BrowserSession({ syncEnabled: false }))
for (const [id, request] of JSON.parse(process.argv[1]).entries())
  console.log(JSON.stringify(await handler.dispatch({ jsonrpc: '2.0', id, ...request })))
process.exit(0)
'''
    result = subprocess.run([str(work / 'tools/bin/node'), '--input-type=module', '-e', script, json.dumps(requests)],
                            cwd=directory, env=dict(os.environ, HOME=str(work)), capture_output=True, text=True, timeout=120)
    print(result.stdout[-4000:], result.stderr[-4000:], flush=True)
    assert result.returncode == 0
    answers = [json.loads(line)['result'] for line in result.stdout.splitlines()]
    assert not any(answer.get('isError') for answer in answers[1:]), 'Chrome did not open the page.'
    assert '42' in answers[2]['content'][0]['text']


def main():
    files = Path(sys.argv[1]).resolve(strict=True)
    limits = {'cairn': 256 * 1024 ** 2, 'tools.zip': host.node.TOOLS_COMPRESSED, 'browser.zip': host.node.BROWSER_COMPRESSED}
    for name, limit in limits.items():
        size = (files / name).stat().st_size
        print(f'{name}: {size / 1024 ** 2:.1f} MiB', flush=True)
        assert 0 < size <= limit, name

    with tempfile.TemporaryDirectory(prefix='cairn-release-') as temporary:
        work = Path(temporary)
        os.link(files / 'cairn', work / 'cairn')
        host.node.unpack_tools(files / 'tools.zip', work)
        host.verify_workload_tools(work)
        browser = work / 'browser'
        host.node.unpack_browser(files / 'browser.zip', browser)
        check_browser(browser, work)
    subprocess.run([str(files / 'cairn-node-gateway-macos-arm64'), '--version'], check=True, timeout=60)


if __name__ == '__main__':
    main()
