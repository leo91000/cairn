import process from 'node:process'

// Test subprocesses must use fixture credentials, even when launched by a live
// coding agent whose environment includes a manager authentication socket.
// They must also not inherit the agent's native attempt identity: production
// code reads it to select native-only behavior, such as reporting a full disk
// as a coded native disk failure instead of an internal error. Tests that need
// it set it on their own processes.
export function isolateTestCredentials() {
  delete process.env.CAIRN_NATIVE_ATTEMPT_ID
  for (const key of ['CAIRN_AUTH_SOCKET', 'CLAUDE_SECURESTORAGE_CONFIG_DIR', 'CAIRN_MCP_RUN_TOKEN', 'CODEX_HOME', 'OPENAI_API_KEY', 'CODEX_API_KEY', 'CLAUDE_CONFIG_DIR', 'CLAUDE_CODE_OAUTH_TOKEN', 'ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'CAIRN_OPENCODE_HOME', 'OPENCODE_AUTH_CONTENT', 'OPENCODE_CONFIG_CONTENT', 'OPENCODE_CONFIG_DIR', 'OPENCODE_CONFIG', 'OPENCODE_SERVER_PASSWORD', 'OPENROUTER_API_KEY', 'GEMINI_API_KEY', 'CAIRN_ANTIGRAVITY_HOME', 'CAIRN_ACP_HOME', 'KIRO_API_KEY', 'GOOGLE_APPLICATION_CREDENTIALS', 'GOOGLE_CLOUD_PROJECT', 'GOOGLE_CLOUD_QUOTA_PROJECT', 'GOOGLE_CLOUD_LOCATION', 'GOOGLE_GENAI_USE_VERTEXAI', 'AGY_ADC_AUTH', 'GOOGLE_GENERATIVE_AI_API_KEY', 'GROQ_API_KEY', 'DEEPSEEK_API_KEY', 'MISTRAL_API_KEY', 'XAI_API_KEY'])
    delete process.env[key]
}
