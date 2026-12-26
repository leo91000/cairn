//! The coding engines and tools installed beside the node service.
use crate::{
    error::{Error, Result},
    process::Environment,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What Windows programs need to start at all, and nothing about this service.
const SYSTEM_VARIABLES: &[&str] = &[
    "ALLUSERSPROFILE",
    "COMPUTERNAME",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "ComSpec",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "PSModulePath",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "PUBLIC",
    "SystemDrive",
    "SystemRoot",
    "USERDOMAIN",
    "USERNAME",
    "windir",
];

/// The tool bundle, once it is known to belong to this release.
pub(super) fn bundle(runtime: &str) -> Result<PathBuf> {
    let bundle = PathBuf::from(
        std::env::var("CAIRN_NATIVE_TOOLS")
            .map_err(|_| Error::bad("Missing native tool bundle."))?,
    );
    let release = bundle
        .parent()
        .ok_or_else(|| Error::bad("Invalid native tool bundle path."))?
        .join("release.json");
    let release: Value = serde_json::from_slice(&std::fs::read(release)?)?;
    let expected = crate::nodes::component_runtime();
    if release["runtimeId"] != expected
        || release["os"] != "windows"
        || release["arch"] != "x86_64"
        || !bundle.join("manifest.json").is_file()
        || !shell(&bundle).is_file()
    {
        return Err(Error::conflict(
            "Native tool version mismatch; run the installation command again on this computer.",
        ));
    }
    if runtime != expected {
        return Err(Error::unavailable(
            "The pinned coding-engine runtime is not installed on this native node.",
        ));
    }
    Ok(bundle)
}

/// Agents and jobs use the same shell syntax as on Linux nodes.
fn shell(bundle: &Path) -> PathBuf {
    bundle.join("git").join("bin").join("bash.exe")
}

/// The complete environment of a workload. The service's own variables hold node
/// credentials, so nothing else is inherited.
pub(super) fn environment(bundle: &Path, home: &Path, temporary: &Path) -> Result<Environment> {
    let mut environment: Environment = SYSTEM_VARIABLES
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
        .collect();
    let executable = std::env::current_exe()?;
    let own = executable
        .parent()
        .ok_or_else(|| Error::internal("The Cairn binary has no directory."))?;
    let mut path = vec![
        own.to_owned(),
        bundle.join("bin"),
        // `usr/bin` would hide Windows' own `find` and `sort` outside the shell.
        bundle.join("git").join("cmd"),
        home.join(".local").join("bin"),
    ];
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let path = std::env::join_paths(path).map_err(Error::internal)?;

    let spelled = |path: &Path| path.to_string_lossy().into_owned();
    let shell = spelled(&shell(bundle));
    let profile = home.join("AppData");
    environment.extend([
        ("PATH".into(), path.to_string_lossy().into_owned()),
        ("HOME".into(), spelled(home)),
        ("USERPROFILE".into(), spelled(home)),
        ("APPDATA".into(), spelled(&profile.join("Roaming"))),
        ("LOCALAPPDATA".into(), spelled(&profile.join("Local"))),
        // GitHub access is installed here. The CLI would look in `APPDATA`.
        (
            "GH_CONFIG_DIR".into(),
            spelled(&home.join(".config").join("gh")),
        ),
        ("TEMP".into(), spelled(temporary)),
        ("TMP".into(), spelled(temporary)),
        ("TMPDIR".into(), spelled(temporary)),
        ("CAIRN_NATIVE_TOOLS".into(), spelled(bundle)),
        (crate::background_jobs::SHELL_ENV.into(), shell.clone()),
        ("CLAUDE_CODE_GIT_BASH_PATH".into(), shell),
    ]);
    if let Ok(browser) = std::env::var("CAIRN_NATIVE_BROWSER")
        && Path::new(&browser).join("manifest.json").is_file()
    {
        environment.insert("CAIRN_BROWSER_DIR".into(), browser);
    }
    Ok(environment)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_access_is_read_where_grants_install_it() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let environment = environment(root.path(), &home, root.path()).unwrap();
        assert_eq!(
            Path::new(&environment["GH_CONFIG_DIR"]),
            home.join(".config").join("gh")
        );
    }
}
