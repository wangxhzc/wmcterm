//! Build-time test entry. Only the separate fixture executable can admit these launch plans.

use super::{Claim, Endpoint};
use crate::containment::{ContainedProcess, Limits};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    fs,
    io::{Read, empty, sink},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;
use wmcterm_codex::headless::CodexProvider;
use wmcterm_orchestration::provider::{
    AgentProvider, Event, FakeProvider, LaunchPlan, Operation, ProviderIo, Sandbox, TurnStatus,
};

const VERSION: &str = "0.174.0";

pub struct FixtureHost {
    config: Config,
}
enum Config {
    Fake,
    Codex {
        executable: PathBuf,
        cgroup: PathBuf,
        port: u16,
        host_network_probe: bool,
        online_home: Option<PathBuf>,
    },
}

impl FixtureHost {
    pub fn from_args() -> Result<Self> {
        let root = wmcterm_orchestration::data_dir()?.canonicalize()?;
        let expected_parent = root.parent().context("missing fixture parent")?;
        let meta = fs::metadata(expected_parent)?;
        ensure!(
            expected_parent.parent() == Some(Path::new("/tmp"))
                && expected_parent
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("wmcterm-runtime-"))
                && root.file_name().and_then(|name| name.to_str()) == Some("data")
                && meta.uid() == unsafe { libc::geteuid() }
                && meta.mode() & 0o077 == 0,
            "expected private /tmp runtime fixture"
        );
        let args: Vec<_> = std::env::args().skip(1).collect();
        let config = match args.as_slice() {
            [kind] if kind == "fake" => Config::Fake,
            [kind, executable, cgroup, port]
                if matches!(
                    kind.as_str(),
                    "codex" | "codex-host-network-probe" | "codex-online"
                ) =>
            {
                let host_network_probe = kind != "codex";
                let executable = Path::new(executable).canonicalize()?;
                ensure!(
                    executable.starts_with("/usr") && executable.is_file(),
                    "expected installed Codex executable"
                );
                let cgroup = Path::new(cgroup).canonicalize()?;
                ensure!(
                    cgroup
                        .components()
                        .any(|part| part.as_os_str().to_str().is_some_and(|s| s
                            .starts_with("wmcterm-verify-")
                            && s.ends_with(".service"))),
                    "expected dedicated transient systemd unit"
                );
                crate::containment::validate_delegation(&cgroup)?;
                let links = fs::read_to_string("/proc/net/dev")?;
                ensure!(
                    links
                        .lines()
                        .skip(2)
                        .filter_map(|line| line.split_once(':'))
                        .all(|(device, _)| device.trim() == "lo")
                        != host_network_probe,
                    "network namespace does not match the fixture mode"
                );
                let online_home = if kind == "codex-online" {
                    let receipt = fs::symlink_metadata(expected_parent.join("isolation-verified"))?;
                    let home = expected_parent.join("account");
                    let credentials = fs::symlink_metadata(home.join("auth.json"))?;
                    ensure!(
                        receipt.is_file()
                            && receipt.uid() == meta.uid()
                            && receipt.mode() & 0o077 == 0
                            && fs::canonicalize(&home)? == home
                            && fs::metadata(&home)?.is_dir()
                            && fs::metadata(&home)?.mode() & 0o077 == 0
                            && fs::metadata(&home)?.uid() == meta.uid()
                            && credentials.is_file()
                            && credentials.uid() == meta.uid()
                            && credentials.mode() & 0o077 == 0
                            && credentials.nlink() == 1,
                        "online acceptance requires a private browser-authorized Codex home and verified isolation"
                    );
                    // Consumes the trial even if launching the daemon or an upstream request fails.
                    fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(expected_parent.join("online-attempted"))
                        .context("online trial already attempted")?;
                    Some(home)
                } else {
                    None
                };
                Config::Codex {
                    executable,
                    cgroup,
                    port: port.parse()?,
                    host_network_probe,
                    online_home,
                }
            }
            _ => bail!(
                "usage: wmctermd-runtime-fixture fake | codex | codex-host-network-probe | codex-online INSTALLED_EXECUTABLE CGROUP LOOPBACK_PORT"
            ),
        };
        Ok(Self { config })
    }

    pub(crate) fn single_run(&self) -> bool {
        matches!(
            self.config,
            Config::Codex {
                online_home: Some(_),
                ..
            }
        )
    }

    pub(crate) fn provider(&self) -> &'static str {
        match self.config {
            Config::Fake => "fake",
            Config::Codex { .. } => "codex",
        }
    }

    pub(crate) fn launch_evidence(&self, run: &str) -> Result<serde_json::Value> {
        match &self.config {
            Config::Fake => Ok(json!({"provider":"fake","effect_boundary":"in_process_fake"})),
            Config::Codex {
                cgroup,
                host_network_probe,
                ..
            } => Ok(
                json!({"provider":"codex","scope":cgroup.join(format!("wmcterm-run-{}", Uuid::parse_str(run)?)),
                "parent_inode":fs::metadata(cgroup)?.ino(),"boot_id":boot_id()?,"effect_boundary":if *host_network_probe {"host_network_fixture"} else {"isolated_loopback"}}),
            ),
        }
    }

    pub(crate) fn recover_scopes(&self, db: &rusqlite::Connection, epoch: &str) -> Result<()> {
        let Config::Codex { cgroup, .. } = &self.config else {
            return Ok(());
        };
        let inode = fs::metadata(cgroup)?.ino();
        let boot = boot_id()?;
        let mut stmt = db.prepare("SELECT i.resource_id,i.input_json FROM operation_intents i JOIN runs r ON r.id=i.resource_id
            WHERE i.kind='runner.launch' AND i.resource_type='run' AND r.state='uncertain' AND r.daemon_epoch<>?1")?;
        let rows = stmt.query_map([epoch], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (run, evidence) = row?;
            let planned: serde_json::Value = serde_json::from_str(&evidence)?;
            let path = cgroup.join(format!("wmcterm-run-{}", Uuid::parse_str(&run)?));
            if planned["scope"].as_str() != path.to_str()
                || planned["parent_inode"].as_u64() != Some(inode)
                || planned["boot_id"].as_str() != Some(&boot)
            {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => {
                    crate::containment::recover_scope(&path, std::time::Duration::from_secs(3))?
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                _ => bail!("invalid prior Runner scope"),
            }
            db.execute("UPDATE runs SET process_json=json_set(COALESCE(process_json,'{}'),'$.restart_scope_empty',json('true'))
                WHERE id=?1 AND state='uncertain'", [&run])?;
        }
        Ok(())
    }

    pub(super) fn launch(&self, claim: &Claim) -> Result<Endpoint> {
        let (expected_permission_profile, version, cwd) = match self.config {
            Config::Fake => (
                None,
                "fixture-v1",
                claim.path.to_str().context("non-UTF8 worktree")?,
            ),
            Config::Codex { .. } => (Some("wmcterm-runtime".into()), VERSION, "/workspace"),
        };
        let plan = LaunchPlan {
            expected_permission_profile,
            allow_worktree_read_approval: false,
            version: version.into(),
            cwd: cwd.into(),
            model: (claim.definition.model != "default").then(|| claim.definition.model.clone()),
            sandbox: claim.definition.sandbox,
            approval: claim.definition.approval,
        };
        match &self.config {
            Config::Fake => {
                let provider = FakeProvider::scripted(vec![
                    (Operation::Initialize, vec![reply(json!({}))]),
                    (
                        Operation::ThreadStart,
                        vec![reply(json!({"thread":{"id":"fake-thread"}}))],
                    ),
                    (
                        Operation::TurnStart {
                            thread: "fake-thread".into(),
                            text: claim.prompt.clone(),
                        },
                        vec![
                            reply(json!({"turn":{"id":"fake-turn"}})),
                            Event::Output {
                                thread: "fake-thread".into(),
                                turn: "fake-turn".into(),
                                item: "fake-item".into(),
                                delta: "Fake provider completed.".into(),
                            },
                            Event::TurnEnded {
                                thread: "fake-thread".into(),
                                turn: "fake-turn".into(),
                                status: TurnStatus::Completed,
                            },
                        ],
                    ),
                ]);
                Ok(Endpoint {
                    connection: provider.connect(
                        ProviderIo {
                            reader: Box::new(empty()),
                            writer: Box::new(sink()),
                        },
                        plan,
                    )?,
                    process: None,
                    stderr: None,
                })
            }
            Config::Codex {
                executable,
                cgroup,
                port,
                host_network_probe,
                online_home,
            } => Self::launch_codex(
                claim,
                plan,
                executable,
                cgroup,
                *port,
                (*host_network_probe, online_home.as_deref()),
            ),
        }
    }

    fn launch_codex(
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
}

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

fn boot_id() -> Result<String> {
    Ok(Uuid::parse_str(fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim())?.to_string())
}

fn reply(result: serde_json::Value) -> Event {
    Event::Reply {
        id: 0,
        result: Ok(result),
    }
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
