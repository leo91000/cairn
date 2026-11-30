pub fn callback_url(origin: &str, installation: &str) -> String {
    format!("{origin}/installations/{installation}/mcps/callback")
}

pub fn client_metadata_url(origin: &str, installation: &str) -> String {
    format!("{origin}/oauth/mcp-clients/{installation}.json")
}
