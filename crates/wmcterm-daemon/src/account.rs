use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use wmcterm_codex::headless::SUPPORTED_VERSIONS;
use wmcterm_orchestration::provider::AgentProvider;

pub(super) fn pinned_codex(path: &Path) -> Result<(PathBuf, &'static str)> {
    let path = path
        .canonicalize()
        .context("Codex executable unavailable")?;
    let meta = fs::metadata(&path)?;
    ensure!(
        path.starts_with("/usr") && meta.is_file() && meta.mode() & 0o002 == 0,
        "expected an installed Codex executable under /usr"
    );
    let output = Command::new(&path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("CODEX_HOME", "/dev/null")
        .env("HOME", "/dev/null")
        .arg("--version")
        .output()?;
    ensure!(
        output.status.success(),
        "unable to query Codex executable version"
    );
    let stdout = String::from_utf8(output.stdout).context("invalid Codex version output")?;
    let detected = stdout.trim().strip_prefix("codex-cli ").unwrap_or("");
    let Some(version) = SUPPORTED_VERSIONS.iter().copied().find(|v| *v == detected) else {
        bail!(
            "unsupported Codex version {detected:?}: expected {}",
            SUPPORTED_VERSIONS.join(" or ")
        );
    };
    Ok((path, version))
}

pub fn account_command(action: &str, executable: &Path) -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    ensure!(uid != 0, "Codex account commands require an ordinary user");
    let root = wmcterm_orchestration::data_dir()?;
    let home = root.join("codex-home");
    let mut lock = None;
    if action == "login" || action == "logout" {
        crate::server::private_directory(&root, uid)?;
        ensure!(
            root.canonicalize()? == root,
            "expected a canonical daemon data directory"
        );
        lock = Some(
            crate::server::lock_directory(&root, uid)
                .context("stop wmctermd before changing its Codex account")?,
        );
        crate::server::private_directory(&home, uid)?;
    }
    let (codex, version) = pinned_codex(executable)?;
    if action == "capabilities" {
        let report = wmcterm_codex::headless::CodexProvider.probe(version)?;
        println!(
            "{}",
            json!({"provider":"codex","version":version,"capabilities":report.capabilities})
        );
        return Ok(());
    }
    let auth = home.join("auth.json");
    match fs::symlink_metadata(&auth) {
        Ok(_) => ensure!(
            crate::private_codex_home(&home, uid),
            "unsafe dedicated Codex authentication file"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if action == "status" || action == "logout" {
                println!("{}", json!({"chatgpt_authenticated":false}));
                return Ok(());
            }
        }
        Err(error) => return Err(error.into()),
    }
    ensure!(
        home.canonicalize()? == home,
        "expected a canonical Codex home"
    );
    let mut command = dedicated_command(&codex, &home);
    if action == "login" {
        if let Ok(proxy) = std::env::var("WMCTERMD_CODEX_HTTPS_PROXY") {
            let port = crate::runner::codex_launcher::loopback_proxy_port(&proxy)?;
            command.env("HTTPS_PROXY", format!("http://127.0.0.1:{port}"));
        }
        for key in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "XAUTHORITY",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        ensure!(
            command.arg("login").status()?.success(),
            "dedicated Codex login failed"
        );
        ensure!(
            crate::private_codex_home(&home, uid),
            "unsafe dedicated Codex authentication file"
        );
    } else if action == "logout" {
        ensure!(
            command.arg("logout").output()?.status.success(),
            "dedicated Codex logout failed"
        );
        ensure!(
            !auth.exists(),
            "dedicated Codex authentication file remains after logout"
        );
    } else if action == "status" {
        let authenticated = chatgpt_authenticated(&codex, &home)?;
        println!("{}", json!({"chatgpt_authenticated":authenticated}));
    } else {
        bail!("expected account login, logout, status, or capabilities");
    }
    drop(lock);
    Ok(())
}

fn dedicated_command(codex: &Path, home: &Path) -> Command {
    let mut command = Command::new(codex);
    command
        .env_clear()
        .env("HOME", home)
        .env("CODEX_HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(home)
        .args([
            "-c",
            "forced_login_method=\"chatgpt\"",
            "-c",
            "cli_auth_credentials_store=\"file\"",
        ])
        .stdin(Stdio::null());
    command
}

pub(super) fn chatgpt_authenticated(codex: &Path, home: &Path) -> Result<bool> {
    let result = dedicated_command(codex, home)
        .args(["login", "status"])
        .output()?;
    Ok(result.status.success()
        && [&result.stdout, &result.stderr].iter().any(|output| {
            String::from_utf8_lossy(output)
                .lines()
                .any(|line| line.trim() == "Logged in using ChatGPT")
        }))
}
