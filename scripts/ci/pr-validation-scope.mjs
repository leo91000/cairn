export function validationScope(files) {
  const shared = files.some(file => /^(?:crates\/contracts\/|packages\/contracts\/|scripts\/dev\/generate-contracts\.mjs$|tests\/fixtures\/)/.test(file))
  const tooling = files.some(file => /^(?:\.github\/|package\.json$|pnpm-lock\.yaml$|scripts\/ci\/(?:validate-pr|pr-validation-scope|pr-validation-required)\.mjs$)/.test(file))
  return {
    contracts: shared || tooling || files.some(file => file.startsWith('crates/') || ['Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml'].includes(file)),
  }
}
