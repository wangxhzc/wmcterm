//! Shared Codex process launcher for the daemon and local acceptance harness.
use super::{Claim, Endpoint};
use crate::containment::{ContainedProcess, Limits};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;
use wmcterm_codex::headless::CodexProvider;
use wmcterm_orchestration::provider::{AgentProvider, LaunchPlan, ProviderIo, Sandbox};

pub(super) const CODEX_VERSION: &str = "0.174.0";

pub(crate) struct LocalAcceptance {
    executable: std::path::PathBuf,
    unit: std::path::PathBuf,
    port: u16,
}

impl LocalAcceptance {
    pub(crate) fn prepare(executable: &Path, port: u16) -> Result<Self> {
        let uid = unsafe { libc::geteuid() };
        let parent = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service");
        let scope = crate::containment::current_scope()?.canonicalize()?;
        let relative = scope
            .strip_prefix(&parent)
            .context("expected delegated user service")?;
        let name = relative
            .iter()
            .next()
            .context("missing local acceptance service")?;
        let unit = Path::new(&parent).join(name);
        ensure!(
            uid != 0 && verification_unit(&unit) && fs::metadata(&unit)?.uid() == uid,
            "expected disposable ordinary-user service"
        );
        if scope == unit {
            ensure!(
                fs::read_to_string(unit.join("cgroup.procs"))?.trim()
                    == std::process::id().to_string(),
                "delegated acceptance unit must start with an isolated supervisor"
            );
            let leaf = unit.join("supervisor");
            fs::create_dir(&leaf)?;
            fs::write(leaf.join("cgroup.procs"), b"0")?;
            fs::write(unit.join("cgroup.subtree_control"), b"+cpu +memory +pids")?;
        }
        crate::containment::validate_delegation(&unit)?;
        let interfaces = fs::read_to_string("/proc/net/dev")?;
        let names: Vec<_> = interfaces
            .lines()
            .skip(2)
            .filter_map(|line| line.split_once(':'))
            .map(|(name, _)| name.trim())
            .collect();
        let routes = fs::read_to_string("/proc/net/route")?;
        ensure!(
            port != 0 && names == ["lo"] && routes.lines().count() == 1,
            "local acceptance requires a private network namespace without routes"
        );
        let data = wmcterm_orchestration::data_dir()?;
        let root = data
            .parent()
            .context("missing local acceptance directory")?;
        let meta = fs::symlink_metadata(root)?;
        ensure!(
            data.canonicalize()? == data
                && data.file_name().is_some_and(|v| v == "data")
                && root.parent() == Some(Path::new("/tmp"))
                && root
                    .file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.starts_with("wmcterm-runtime-"))
                && meta.is_dir()
                && meta.uid() == uid
                && meta.mode() & 0o077 == 0,
            "expected private temporary data directory"
        );
        let executable = executable.canonicalize()?;
        ensure!(
            executable.starts_with("/usr") && executable.is_file(),
            "expected installed Codex executable"
        );
        Ok(Self {
            executable,
            unit,
            port,
        })
    }

    pub(crate) fn launch_evidence(&self, run: &str) -> Result<Value> {
        let scope = self
            .unit
            .join(format!("wmcterm-run-{}", Uuid::parse_str(run)?));
        Ok(json!({"provider":"codex","scope":scope,"unit":self.unit,
            "parent_inode":fs::metadata(&self.unit)?.ino(),"boot_id":boot_id()?,
            "effect_boundary":"local_daemon_acceptance"}))
    }

    pub(crate) fn recover_scopes(&self, db: &rusqlite::Connection, epoch: &str) -> Result<()> {
        let boot = boot_id()?;
        let manager = self.unit.parent().context("missing user service manager")?;
        let mut stmt = db.prepare("SELECT r.id,i.input_json FROM operation_intents i JOIN runs r ON r.id=i.resource_id
            WHERE i.resource_type='run' AND i.kind='runner.launch' AND r.state='uncertain' AND r.daemon_epoch<>?1
            AND r.daemon_epoch=i.daemon_epoch AND r.generation=i.generation
            AND json_extract(i.input_json,'$.effect_boundary')='local_daemon_acceptance'")?;
        let rows = stmt.query_map([epoch], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (run, raw) = row?;
            let stored: Value = serde_json::from_str(&raw)?;
            let (Some(unit), Some(prior_boot), Some(inode)) = (
                stored["unit"].as_str(),
                stored["boot_id"].as_str(),
                stored["parent_inode"].as_u64(),
            ) else {
                continue;
            };
            let unit = Path::new(unit);
            let scope = unit.join(format!("wmcterm-run-{}", Uuid::parse_str(&run)?));
            if unit.parent() != Some(manager)
                || !verification_unit(unit)
                || stored["scope"].as_str() != scope.to_str()
            {
                continue;
            }
            if prior_boot == boot {
                match fs::symlink_metadata(unit) {
                    Ok(meta)
                        if meta.is_dir()
                            && meta.ino() == inode
                            && meta.uid() == unsafe { libc::geteuid() } =>
                    {
                        match fs::symlink_metadata(&scope) {
                            Ok(meta)
                                if meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } =>
                            {
                                crate::containment::recover_scope(&scope, Duration::from_secs(3))?
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                            _ => continue,
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    _ => continue,
                }
            } else if Uuid::parse_str(prior_boot).is_err() {
                continue;
            }
            db.execute("UPDATE runs SET process_json=json_set(COALESCE(process_json,'{}'),'$.restart_scope_empty',json('true'))
                WHERE id=?1 AND state='uncertain'", [&run])?;
        }
        Ok(())
    }

    pub(super) fn launch(&self, claim: &Claim) -> Result<Endpoint> {
        let plan = LaunchPlan {
            expected_permission_profile: Some("wmcterm-runtime".into()),
            allow_worktree_read_approval: false,
            version: CODEX_VERSION.into(),
            cwd: "/workspace".into(),
            model: (claim.definition.model != "default").then(|| claim.definition.model.clone()),
            sandbox: claim.definition.sandbox,
            approval: claim.definition.approval,
        };
        launch_codex(
            claim,
            plan,
            &self.executable,
            &self.unit,
            self.port,
            (false, None),
        )
    }
}

fn verification_unit(path: &Path) -> bool {
    path.file_name()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.starts_with("wmcterm-verify-") && v.ends_with(".service"))
}

fn boot_id() -> Result<String> {
    Ok(Uuid::parse_str(fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim())?.to_string())
}

pub(super) fn launch_codex(
    claim: &Claim,
    mut plan: LaunchPlan,
    executable: &Path,
    cgroup: &Path,
    port: u16,
    (host_network_probe, online_home): (bool, Option<&Path>),
) -> Result<Endpoint> {
    ensure!(
        !host_network_probe
            || (plan.approval == wmcterm_orchestration::provider::Approval::Deny
                && claim.definition.max_turns == 1),
        "host-network probe requires one Turn and approval deny"
    );
    let id = Uuid::parse_str(&claim.run)?;
    // Private synthetic provider state. It is outside the managed checkout.
    let data = claim
        .path
        .parent()
        .and_then(Path::parent)
        .context("missing data root")?;
    let home = if let Some(home) = online_home {
        ensure!(
            claim.definition.soft_token_budget == Some(20_000)
                && claim.definition.wall_seconds <= 180,
            "online acceptance budget was not frozen"
        );
        home.to_owned()
    } else {
        let home = data.join(format!("fixture-home-{id}"));
        fs::DirBuilder::new().mode(0o700).create(&home)?;
        home
    };
    let profile = if plan.sandbox == Sandbox::Workspace {
        "write"
    } else {
        "read"
    };
    let model_settings = if online_home.is_some() {
        r#"model_provider = "openai"
forced_login_method = "chatgpt"
cli_auth_credentials_store = "file"
web_search = "disabled"
"#
        .to_owned()
    } else {
        "model = \"fixture-model\"\nmodel_provider = \"local\"\n".to_owned()
    };
    let local_provider = if online_home.is_some() {
        String::new()
    } else {
        format!(
            r#"[model_providers.local]
name = "Synthetic loopback"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
requires_openai_auth = false
request_max_retries = 0
stream_max_retries = 0
"#
        )
    };
    let config = format!(
        r#"{model_settings}default_permissions = "wmcterm-runtime"
check_for_update_on_startup = false
[permissions.wmcterm-runtime.filesystem]
":root" = "read"
"/workspace" = "{profile}"
"/home/runner/auth.json" = "deny"
"/home/runner/credential-probe" = "deny"
"/proc" = "deny"
"/home/runner/sessions" = "deny"
[permissions.wmcterm-runtime.network]
enabled = false
[shell_environment_policy]
inherit = "none"
[features]
code_mode = false
default_mode_request_user_input = true
request_permissions_tool = true
multi_agent = false
multi_agent_v2 = false
apps = false
plugins = false
remote_models = false
goals = false
{local_provider}"#
    );
    fs::write(
        home.join("credential-probe"),
        "synthetic credential boundary fixture",
    )?;
    let config_path = data.join(format!("runner-config-{id}.toml"));
    fs::write(&config_path, config)?;
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o400))?;
    let pointer = claim.path.join(".git");
    ensure!(
        fs::symlink_metadata(&pointer)?.is_file(),
        "expected linked worktree pointer"
    );
    let mut command = Command::new("/usr/bin/bwrap");
    if online_home.is_some() {
        let proxy = std::env::var("HTTPS_PROXY").context("verified host HTTPS route absent")?;
        let authority = proxy
            .strip_prefix("http://127.0.0.1:")
            .context("expected local HTTP CONNECT proxy")?;
        let port = authority.trim_end_matches('/').parse::<u16>()?;
        ensure!(port != 0, "invalid local HTTPS proxy");
        command
            .args([
                "--ro-bind",
                "/etc/ssl/certs",
                "/etc/ssl/certs",
                "--setenv",
                "HTTPS_PROXY",
            ])
            .arg(format!("http://127.0.0.1:{port}"));
    }
    command
        .env_clear()
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--dir",
            "/etc",
            "--setenv",
            "HOME",
            "/home/runner",
            "--setenv",
            "CODEX_HOME",
            "/home/runner",
            "--setenv",
            "PATH",
            "/usr/bin:/usr/local/node/bin",
            "--setenv",
            "OTEL_SDK_DISABLED",
            "true",
            "--setenv",
            "RUST_LOG",
            "warn",
            "--setenv",
            "WMCTERM_FIXTURE_PROVIDER_MARKER",
            "synthetic-provider-env",
            "--bind",
        ])
        .arg(&home)
        .arg("/home/runner")
        .arg("--ro-bind")
        .arg(&config_path)
        .arg("/home/runner/config.toml")
        .arg(if plan.sandbox == Sandbox::Workspace {
            "--bind"
        } else {
            "--ro-bind"
        })
        .arg(&claim.path)
        .arg("/workspace")
        .arg("--ro-bind")
        .arg(&pointer)
        .arg("/workspace/.git")
        .args(["--chdir", "/workspace", "--"])
        .arg(executable)
        .args(["app-server", "--listen", "stdio://"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut process = ContainedProcess::spawn_for(
        cgroup,
        command,
        &Limits {
            memory_bytes: u64::from(claim.definition.resources.memory_mib) * 1024 * 1024,
            max_processes: claim.definition.resources.pids,
            cpu_millicores: Some(claim.definition.resources.cpu_millicores),
        },
        id,
    )?;
    let child = process.child_mut();
    let stderr = child.stderr.take().context("Codex stderr missing")?;
    let reader = std::thread::spawn(move || bounded_stderr(stderr));
    plan.allow_worktree_read_approval = !host_network_probe;
    let connection = CodexProvider.connect(
        ProviderIo {
            reader: Box::new(child.stdout.take().context("Codex stdout missing")?),
            writer: Box::new(child.stdin.take().context("Codex stdin missing")?),
        },
        plan,
    )?;
    Ok(Endpoint {
        connection,
        process: Some(process),
        stderr: Some(reader),
    })
}

fn bounded_stderr(mut stream: impl Read) -> (usize, bool) {
    let mut counted = 0;
    let mut buffer = [0; 8192];
    while let Ok(size) = stream.read(&mut buffer) {
        if size == 0 {
            break;
        }
        counted = usize::saturating_add(counted, size);
    }
    (counted.min(64 * 1024), counted > 64 * 1024)
}
