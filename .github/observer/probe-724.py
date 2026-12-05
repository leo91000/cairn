"""#724 probe: cold Docker tool acquisition/prep with the real prepare_docker_tools()
of a given native-host.py, plus per-asset canonical vs official API route checks.
Never prints redirect targets (only their host), never sends a credential."""
import copy, hashlib, importlib.util, json, os, platform, shutil, sys, tempfile, time
import urllib.error, urllib.parse, urllib.request
from pathlib import Path

events = []
_real_urlopen = urllib.request.urlopen


class Counted:
    def __init__(self, response, record):
        self.response, self.record, self.hash, self.started = response, record, hashlib.sha256(), time.monotonic()
        record['bytes'] = 0

    def read(self, *args):
        chunk = self.response.read(*args)
        self.record['bytes'] += len(chunk)
        self.hash.update(chunk)
        if not chunk:
            self.record['sha256'] = self.hash.hexdigest()
            self.record['transferSeconds'] = round(time.monotonic() - self.started, 3)
        return chunk

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.response.close()

    def close(self):
        self.response.close()

    def __getattr__(self, name):
        return getattr(self.response, name)


def logged_urlopen(request, *args, **kwargs):
    url = request.full_url if isinstance(request, urllib.request.Request) else request
    record = dict(request=url, started=time.time())
    events.append(record)
    started = time.monotonic()
    try:
        response = _real_urlopen(request, *args, **kwargs)
    except urllib.error.HTTPError as error:
        record.update(status=error.code, seconds=round(time.monotonic() - started, 3))
        raise
    except Exception as error:
        record.update(error=type(error).__name__, seconds=round(time.monotonic() - started, 3))
        raise
    record.update(status=response.status, finalHost=urllib.parse.urlsplit(response.geturl()).hostname,
                  contentLength=response.headers.get('Content-Length'), seconds=round(time.monotonic() - started, 3))
    return Counted(response, record)


def load(path, install):
    spec = importlib.util.spec_from_file_location(f'native_host_{abs(hash(path))}', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.INSTALL = Path(install)
    module.urllib.request.urlopen = logged_urlopen
    return module


def cold_prepare(path, label, root):
    install = Path(tempfile.mkdtemp(prefix=f'{label}-', dir=root))
    assert not any(install.iterdir())
    host = load(path, install)
    first = len(events)
    started = time.monotonic()
    result = dict(label=label, source=path, coldDirectoryEmpty=True)
    try:
        target = host.prepare_docker_tools()
        result['seconds'] = round(time.monotonic() - started, 3)
        manifest = json.loads((target / 'manifest.json').read_text())
        verified = all(hashlib.sha256((target / n).read_bytes()).hexdigest() == d for n, d in manifest.items())
        result.update(ok=True, inventoryEntries=len(manifest), inventory=sorted(manifest),
                      inventoryVerified=verified, engineApi=json.loads((target / 'engine-api.json').read_text()))
        warm = len(events)
        host.prepare_docker_tools()                    # warm path: manifest integrity check only
        result['warmReuseNetworkRequests'] = len(events) - warm
        # Existing installed-file integrity check: corrupt one file in a copy.
        tampered = Path(tempfile.mkdtemp(prefix=f'{label}-tamper-', dir=root))
        shutil.copytree(target, tampered / 'docker-tools/v2', symlinks=True)
        victim = tampered / 'docker-tools/v2/plugins/docker-compose'
        victim.chmod(0o644); victim.write_bytes(victim.read_bytes() + b'\0')
        host.INSTALL = tampered
        try:
            host.prepare_docker_tools(); result['tamperedInstallRejected'] = False
        except ValueError as error:
            result['tamperedInstallRejected'] = str(error)
        host.INSTALL = install
    except Exception as error:
        result.update(ok=False, error=f'{type(error).__name__}: {error}', seconds=round(time.monotonic() - started, 3))
    pins = {u: d for u, d, _ in host.DOCKER_TOOLS}
    result['requests'] = events[first:]
    for record in result['requests']:
        record['pinMatch'] = record.get('sha256') == pins.get(record['request']) if 'sha256' in record else None
    return result, host


def negative_checks(path, root):
    """Existing pinned digest and extraction checks against real downloads."""
    out = {}
    host = load(path, Path(tempfile.mkdtemp(prefix='neg-digest-', dir=root)))
    slirp = next(t for t in host.DOCKER_TOOLS if 'slirp4netns' in t[0])
    host.DOCKER_TOOLS = ((slirp[0], '0' * 64, slirp[2]),)
    try:
        host.prepare_docker_tools(); out['wrongDigestRejected'] = False
    except ValueError as error:
        out['wrongDigestRejected'] = str(error)
    out['wrongDigestPublished'] = (host.INSTALL / 'docker-tools/v2').exists()
    host = load(path, Path(tempfile.mkdtemp(prefix='neg-extract-', dir=root)))
    kit = next(t for t in host.DOCKER_TOOLS if 'rootlesskit' in t[0])
    host.DOCKER_TOOLS = ((kit[0], kit[1], {'not-in-archive': 'bin/rootlesskit'}),)
    try:
        host.prepare_docker_tools(); out['unapprovedExtractionRejected'] = False
    except (KeyError, ValueError) as error:
        out['unapprovedExtractionRejected'] = f'{type(error).__name__}: {error}'
    out['unapprovedExtractionPublished'] = (host.INSTALL / 'docker-tools/v2').exists()
    return out


def fetch(request):
    record = {}
    started = time.monotonic()
    try:
        with _real_urlopen(request, timeout=60) as response:
            digest, size = hashlib.sha256(), 0
            while chunk := response.read(65536):
                digest.update(chunk); size += len(chunk)
            record.update(status=response.status, finalHost=urllib.parse.urlsplit(response.geturl()).hostname,
                          bytes=size, sha256=digest.hexdigest())
    except urllib.error.HTTPError as error:
        record.update(status=error.code, finalHost=urllib.parse.urlsplit(error.geturl() or '').hostname)
        error.close()
    except Exception as error:
        record.update(error=type(error).__name__)
    record['seconds'] = round(time.monotonic() - started, 3)
    return record


def routes(host, pr_assets):
    out = []
    for url, digest, _ in host.DOCKER_TOOLS:
        entry = dict(asset=url, pin=digest, canonical=fetch(url))
        entry['canonical']['pinMatch'] = entry['canonical'].get('sha256') == digest
        parts = urllib.parse.urlsplit(url)
        if parts.hostname == 'github.com':
            owner, repo, _, _, tag, name = parts.path.strip('/').split('/')
            api = f'https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}'
            meta = {}
            try:
                with _real_urlopen(urllib.request.Request(api, headers={'Accept': 'application/vnd.github+json',
                                                                       'X-GitHub-Api-Version': '2022-11-28'}), timeout=60) as r:
                    release = json.load(r)
                    meta['rateRemaining'] = r.headers.get('X-RateLimit-Remaining')
                asset = next(a for a in release['assets'] if a['name'] == name)
                meta.update(status=200, id=asset['id'], size=asset['size'], digest=asset.get('digest'),
                            digestMatchesPin=asset.get('digest') == f'sha256:{digest}',
                            prAssetIdMatches=pr_assets.get(url, '').endswith(f"/{asset['id']}") if url in pr_assets else None)
                route = f"https://api.github.com/repos/{owner}/{repo}/releases/assets/{asset['id']}"
                entry['apiAsset'] = fetch(urllib.request.Request(route, headers={'Accept': 'application/octet-stream',
                                                                                 'X-GitHub-Api-Version': '2022-11-28'}))
                entry['apiAsset']['pinMatch'] = entry['apiAsset'].get('sha256') == digest
                entry['apiAsset']['sizeMatchesMetadata'] = entry['apiAsset'].get('bytes') == asset['size']
            except urllib.error.HTTPError as error:
                meta.update(status=error.code); error.close()
            except Exception as error:
                meta.update(error=f'{type(error).__name__}: {error}')
            entry['apiMetadata'] = meta
        out.append(entry)
    return out


def main():
    main_source, pr_source, report_path = sys.argv[1], sys.argv[2], sys.argv[3]
    cold_runs = int(os.environ.get('COLD_RUNS', '1'))
    root = Path(tempfile.mkdtemp(prefix='verify-724-'))
    report = dict(environment=dict(label=os.environ.get('PROBE_ENV', 'local'), python=platform.python_version(),
                                   kernel=platform.release(), imageOS=os.environ.get('ImageOS'),
                                   imageVersion=os.environ.get('ImageVersion'), runnerName=os.environ.get('RUNNER_NAME'),
                                   runnerEnvironment=os.environ.get('RUNNER_ENVIRONMENT'), started=time.time(),
                                   proxyEnv=sorted(k for k in os.environ if k.lower().endswith('_proxy'))),
                  sources=dict(main=main_source, pr=pr_source))
    report['mainCold'] = []
    host = None
    for index in range(cold_runs):
        result, host = cold_prepare(main_source, f'main-{index}', root)
        report['mainCold'].append(result)
        print('main cold', index, result.get('ok'), result.get('seconds'), result.get('error', ''),
              [(r['request'].rsplit('/', 1)[-1], r.get('status'), r.get('finalHost'), r.get('bytes'), r.get('pinMatch'))
               for r in result['requests']], flush=True)
    report['negativeChecks'] = negative_checks(main_source, root)
    print('negative', report['negativeChecks'], flush=True)
    pr_result, pr_host = cold_prepare(pr_source, 'pr724', root)
    report['prCold'] = pr_result
    print('pr cold', pr_result.get('ok'), pr_result.get('seconds'), pr_result.get('error', ''),
          [(r['request'].rsplit('/', 1)[-1], r.get('status'), r.get('finalHost'), r.get('bytes'), r.get('sha256', '')[:12])
           for r in pr_result['requests']], flush=True)
    pr_assets = getattr(pr_host, 'DOCKER_GITHUB_ASSETS', {})
    report['pinsIdentical'] = [t[:2] for t in host.DOCKER_TOOLS] == [t[:2] for t in pr_host.DOCKER_TOOLS]
    report['routes'] = routes(host, pr_assets)
    for e in report['routes']:
        print('route', e['asset'].rsplit('/', 1)[-1], 'canonical', e['canonical'].get('status'), e['canonical'].get('finalHost'),
              e['canonical'].get('pinMatch'), 'api', e.get('apiMetadata', {}).get('status'),
              e.get('apiMetadata', {}).get('digestMatchesPin'), e.get('apiMetadata', {}).get('prAssetIdMatches'),
              e.get('apiAsset', {}).get('status'), e.get('apiAsset', {}).get('finalHost'), e.get('apiAsset', {}).get('pinMatch'), flush=True)
    report['environment']['finished'] = time.time()
    Path(report_path).write_text(json.dumps(report, indent=1))
    shutil.rmtree(root, ignore_errors=True)
    ok = all(r.get('ok') for r in report['mainCold'])
    print('MAIN_COLD_ALL_OK' if ok else 'MAIN_COLD_FAILED', flush=True)


if __name__ == '__main__':
    main()
