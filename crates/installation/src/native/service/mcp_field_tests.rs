use crate::{
    coding_agent::mcp::{Configuration, Server},
    microvm::mcp::MCP_FIELDS,
    provider::Provider,
};

#[test]
fn administrator_relays_rewrite_every_coding_agents_mcp_fields() {
    let mut configuration = Configuration::new("token".into());
    configuration.servers.insert(
        "cairn_workspace".into(),
        Server::Http {
            url: format!("{}/mcp-workspace", crate::microvm::mcp::ORIGIN),
            timeout: None,
            enabled_tools: None,
        },
    );
    configuration.servers.insert(
        "cairn_browser".into(),
        Server::Stdio {
            command: "cairn".into(),
            args: vec!["browser-mcp".into()],
            env: std::collections::BTreeMap::from([
                (
                    crate::plugins::cli::ORIGIN_ENV.to_owned(),
                    crate::microvm::mcp::ORIGIN.to_owned(),
                ),
                ("CAIRN_MCP_RUN_TOKEN".to_owned(), "token".to_owned()),
            ]),
            enabled_tools: None,
            tools: crate::browser_profiles::BROWSER_TOOLS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        },
    );
    for provider in Provider::ALL {
        let adapter = provider.adapter();
        let chat = adapter.chat_mcp(&adapter.mcp_configuration(&configuration).unwrap());
        for (field, value) in chat.as_object().unwrap() {
            if value.to_string().contains(crate::microvm::mcp::ORIGIN) {
                assert!(MCP_FIELDS.contains(&field.as_str()), "{provider:?} {field}");
            }
        }
    }
}
