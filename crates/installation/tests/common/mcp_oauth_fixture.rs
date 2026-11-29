use serde_json::Value;
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, BufReader};

/// Runs the OAuth provider fixture and reports its counters on demand.
const OAUTH_PROVIDER: &str = r"
import { mcpProvider } from './tests/fixtures/mcp-provider.ts';
import { createInterface } from 'node:readline';
const mode = process.argv[1];
const challengedDiscovery = mode.startsWith('401-');
const defaultMetadata = mode === 'per-tool' || mode.endsWith('canonical-authority');
const replacement = mode === 'manual-issuer' ? await mcpProvider() : null;
let issuerChanged = false;
const provider = await mcpProvider(mode.startsWith('cimd') ? {
    clientMetadata: true,
    advertisePkce: mode !== 'cimd-no-pkce',
    refusal: mode === 'cimd-refused' ? 'invalid_client' : undefined,
    tokenRefusal: mode === 'cimd-token-refused' ? 'invalid_client' : undefined,
} : mode === 'manual-issuer' ? {
    authorizationServer: () => issuerChanged ? replacement.origin : undefined,
} : mode === 'per-server' ? {} : {
    perToolAuthorization: !challengedDiscovery,
    dynamicRegistration: false,
    resourceMetadata: defaultMetadata ? undefined : challengedDiscovery ? mode.slice(4) : mode,
});
console.log(provider.origin);
for await (const line of createInterface({ input: process.stdin })) {
    if (line === 'expire') {
        provider.expire();
        console.log('expired');
    } else if (line === 'move-issuer') {
        issuerChanged = true;
        console.log('moved');
    } else if (line === 'stats') {
        const stats = { refreshes: provider.refreshes, exchanges: provider.exchanges };
        if (mode.startsWith('cimd')) stats.registrations = provider.registrations;
        console.log(JSON.stringify(stats));
    } else break;
}
await provider.close();
await replacement?.close();
";

/// Follows a consent URL and returns the query of the callback it redirects to.
pub async fn consent_callback(http: &reqwest::Client, consent: &Value) -> HashMap<String, String> {
    let response = http
        .get(consent["url"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    let callback = url::Url::parse(response.headers()["location"].to_str().unwrap()).unwrap();
    callback
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

pub fn oauth_provider(
    mode: &str,
) -> (
    tokio::process::Child,
    tokio::process::ChildStdin,
    tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) {
    let mut provider = tokio::process::Command::new("node")
        .args([
            "--import",
            "tsx",
            "--input-type=module",
            "-e",
            OAUTH_PROVIDER,
            mode,
        ])
        .current_dir(super::repository())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = provider.stdin.take().unwrap();
    let output = BufReader::new(provider.stdout.take().unwrap()).lines();
    (provider, stdin, output)
}
