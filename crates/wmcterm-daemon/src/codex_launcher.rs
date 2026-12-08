//! Shared Codex process launcher for the daemon and local acceptance harness.
use super::{Claim, Endpoint};
use crate::containment::{ContainedProcess, Limits};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    process::Stdio,
    time::Duration,
};
use uuid::Uuid;
use wmcterm_codex::headless::CodexProvider;
use wmcterm_orchestration::provider::{AgentProvider, LaunchPlan, ProviderIo, Sandbox};

pub(crate) const CODEX_VERSION: &str = "0.174.0";

pub(crate) struct LocalAcceptance {
    executable: std::path::PathBuf,
    unit: std::path::PathBuf,
    port: u16,
}

pub(crate) struct ProductionLauncher {
    executable: std::path::PathBuf,
    unit: std::path::PathBuf,
    home: std::path::PathBuf,
    proxy_port: u16,
    trial_budget: Option<u64>,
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
        prepare_unit(&scope, &unit)?;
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
        crate::sandbox_runtime::SandboxRuntime::probe()?;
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
        recover_scopes(db, epoch, &self.unit, "local_daemon_acceptance")
    }

    pub(super) fn launch(&self, claim: &Claim, checkout: &Path) -> Result<Endpoint> {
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
            checkout,
            plan,
            &self.executable,
            &self.unit,
            self.port,
            ModelTransport::Synthetic {
                host_network: false,
            },
        )
    }
}

fn prepare_unit(scope: &Path, unit: &Path) -> Result<()> {
    if scope == unit {
        ensure!(
            fs::read_to_string(unit.join("cgroup.procs"))?.trim() == std::process::id().to_string(),
            "delegated service must start with an isolated supervisor"
        );
        let leaf = unit.join("supervisor");
        fs::create_dir(&leaf)?;
        fs::write(leaf.join("cgroup.procs"), b"0")?;
        fs::write(unit.join("cgroup.subtree_control"), b"+cpu +memory +pids")?;
    }
    crate::containment::validate_delegation(unit)
}

impl ProductionLauncher {
    pub(crate) fn prepare(executable: &Path, trial_budget: Option<u64>) -> Result<Self> {
        let uid = unsafe { libc::geteuid() };
        ensure!(uid != 0, "ordinary_user_required");
        let scope = crate::containment::current_scope()?.canonicalize()?;
        let manager = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service");
        let relative = scope
            .strip_prefix(&manager)
            .context("user_service_required")?;
        let mut unit = std::path::PathBuf::from(&manager);
        for part in relative {
            unit.push(part);
            if part.to_string_lossy().ends_with(".service") {
                break;
            }
        }
        let relative = unit.strip_prefix(&manager)?;
        let verify = trial_budget.is_some();
        ensure!(
            (if verify {
                verification_unit(&unit)
            } else {
                relative
                    .file_name()
                    .is_some_and(|name| name == "wmctermd.service")
            }) && relative.parent().is_some_and(|path| path
                .iter()
                .all(|name| name.to_string_lossy().ends_with(".slice")))
                && fs::metadata(&unit)?.uid() == uid,
            "user_service_required"
        );
        let data = wmcterm_orchestration::data_dir()?;
        let mut receipt = None;
        let home = if verify {
            let root = data.parent().context("missing acceptance root")?;
            let root_meta = fs::symlink_metadata(root)?;
            let flag = fs::symlink_metadata(root.join("isolation-verified"))?;
            ensure!(
                data.canonicalize()? == data
                    && data.file_name().is_some_and(|v| v == "data")
                    && root.parent() == Some(Path::new("/tmp"))
                    && root
                        .file_name()
                        .and_then(|v| v.to_str())
                        .is_some_and(|v| v.starts_with("wmcterm-runtime-online-"))
                    && root_meta.is_dir()
                    && root_meta.uid() == uid
                    && root_meta.mode() & 0o077 == 0
                    && flag.is_file()
                    && flag.uid() == uid
                    && flag.mode() & 0o077 == 0
                    && flag.nlink() == 1,
                "expected a private online acceptance root and verified isolation"
            );
            ensure!(
                matches!(fs::symlink_metadata(data.join("state.db")), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
                "one-shot acceptance requires a new database"
            );
            receipt = Some(root.join("online-attempted"));
            root.join("account")
        } else {
            data.join("codex-home")
        };
        ensure!(
            crate::private_codex_home(&home, uid),
            "dedicated_codex_home_unverified"
        );
        let executable = crate::account::pinned_codex(executable)?;
        if !verify {
            ensure!(
                crate::account::chatgpt_authenticated(&executable, &home)?,
                "dedicated_chatgpt_login_required"
            );
        }
        let proxy = std::env::var("WMCTERMD_CODEX_HTTPS_PROXY")
            .context("production_model_route_unconfigured")?;
        let proxy_port = loopback_proxy_port(&proxy)?;
        crate::sandbox_runtime::SandboxRuntime::probe()?;
        prepare_unit(&scope, &unit)?;
        if let Some(receipt) = receipt {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(receipt)
                .context("online trial already attempted")?;
        }
        Ok(Self {
            executable,
            unit,
            home,
            proxy_port,
            trial_budget,
        })
    }

    pub(crate) fn single_run(&self) -> bool {
        self.trial_budget.is_some()
    }

    pub(crate) fn launch_evidence(&self, run: &str) -> Result<Value> {
        Ok(
            json!({"provider":"codex","scope":self.unit.join(format!("wmcterm-run-{}", Uuid::parse_str(run)?)),
            "unit":self.unit,"parent_inode":fs::metadata(&self.unit)?.ino(),"boot_id":boot_id()?,
            "effect_boundary":"production_online"}),
        )
    }

    pub(crate) fn recover_scopes(&self, db: &rusqlite::Connection, epoch: &str) -> Result<()> {
        recover_scopes(db, epoch, &self.unit, "production_online")
    }

    pub(super) fn launch(&self, claim: &Claim, checkout: &Path) -> Result<Endpoint> {
        if let Some(budget) = self.trial_budget {
            ensure!(
                claim.definition.soft_token_budget == Some(budget)
                    && claim.definition.max_turns == 1
                    && claim.definition.wall_seconds <= 180
                    && claim.definition.approval == wmcterm_orchestration::provider::Approval::Deny,
                "one-shot online acceptance limits were not frozen"
            );
        }
        ensure!(
            crate::private_codex_home(&self.home, unsafe { libc::geteuid() }),
            "dedicated_codex_home_unverified"
        );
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
            checkout,
            plan,
            &self.executable,
            &self.unit,
            0,
            ModelTransport::Production {
                home: &self.home,
                proxy_port: self.proxy_port,
            },
        )
    }
}

pub(crate) fn loopback_proxy_port(proxy: &str) -> Result<u16> {
    let authority = proxy
        .strip_prefix("http://127.0.0.1:")
        .context("expected local HTTP CONNECT proxy")?;
    let port = authority
        .strip_suffix('/')
        .unwrap_or(authority)
        .parse::<u16>()?;
    ensure!(port != 0, "invalid local HTTPS proxy");
    Ok(port)
}

pub(super) enum ModelTransport<'a> {
    Synthetic {
        host_network: bool,
    },
    #[cfg(feature = "runtime-fixture")]
    OnlineTrial {
        home: &'a Path,
    },
    Production {
        home: &'a Path,
        proxy_port: u16,
    },
}

fn recover_scopes(
    db: &rusqlite::Connection,
    epoch: &str,
    current_unit: &Path,
    boundary: &str,
) -> Result<()> {
    let boot = boot_id()?;
    let manager = current_unit
        .parent()
        .context("missing user service manager")?;
    let mut stmt = db.prepare("SELECT r.id,i.input_json FROM operation_intents i JOIN runs r ON r.id=i.resource_id
            WHERE i.resource_type='run' AND i.kind='runner.launch' AND r.state='uncertain' AND r.daemon_epoch<>?1
            AND r.daemon_epoch=i.daemon_epoch AND r.generation=i.generation
            AND json_extract(i.input_json,'$.effect_boundary')=?2")?;
    let rows = stmt.query_map([epoch, boundary], |row| {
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
        let valid_unit = if boundary == "production_online" {
            unit == current_unit
        } else {
            unit.parent() == Some(manager) && verification_unit(unit)
        };
        if !valid_unit || stored["scope"].as_str() != scope.to_str() {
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
                        Ok(meta) if meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } => {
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
    checkout: &Path,
    mut plan: LaunchPlan,
    executable: &Path,
    cgroup: &Path,
    port: u16,
    transport: ModelTransport<'_>,
) -> Result<Endpoint> {
    let (host_network_probe, online_home, proxy_port) = match transport {
        ModelTransport::Synthetic { host_network } => (host_network, None, None),
        #[cfg(feature = "runtime-fixture")]
        ModelTransport::OnlineTrial { home } => {
            ensure!(
                claim.definition.soft_token_budget == Some(20_000)
                    && claim.definition.wall_seconds <= 180,
                "online acceptance budget was not frozen"
            );
            let proxy = std::env::var("HTTPS_PROXY").context("verified host HTTPS route absent")?;
            (true, Some(home), Some(loopback_proxy_port(&proxy)?))
        }
        ModelTransport::Production { home, proxy_port } => (false, Some(home), Some(proxy_port)),
    };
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
    if !matches!(transport, ModelTransport::Production { .. }) {
        fs::write(
            home.join("credential-probe"),
            "synthetic credential boundary fixture",
        )?;
    }
    let config_path = data.join(format!("runner-config-{id}.toml"));
    fs::write(&config_path, config)?;
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o400))?;
    let pointer = checkout.join(".git");
    if claim.review.is_some() {
        ensure!(
            plan.sandbox == Sandbox::ReadOnly && fs::symlink_metadata(&pointer)?.is_dir(),
            "expected standalone read-only review checkout"
        );
    } else {
        ensure!(
            checkout == claim.path && fs::symlink_metadata(&pointer)?.is_file(),
            "expected linked worktree pointer"
        );
    }
    let runtime = crate::sandbox_runtime::SandboxRuntime::open()?;
    let mut command = runtime.command();
    if let Some(port) = proxy_port {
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
        .arg(checkout)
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
