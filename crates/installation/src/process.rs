pub use cairn_installation_core::process::*;

use crate::config::Config;
use std::path::Path;

pub fn codex_environment(config: &Config, home: &Path) -> Environment {
    let mut env = std::env::vars().collect::<Environment>();
    remove_storage_environment(&mut env);
    env.insert("HOME".into(), config.home.to_string_lossy().into_owned());
    env.insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
    for key in ["CODEX_API_KEY", "OPENAI_API_KEY", "CODEX_THREAD_ID"] {
        env.remove(key);
    }
    env
}
