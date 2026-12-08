//! Build-time test entry. Only the separate fixture executable can admit these launch plans.

use super::codex_launcher::{CODEX_VERSION, ModelTransport, launch_codex};
use super::{Claim, Endpoint};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    fs,
    io::{empty, sink},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;
use wmcterm_orchestration::provider::{
    AgentProvider, Event, FakeProvider, LaunchPlan, Operation, ProviderIo, TurnStatus,
};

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
                    ensure!(
                        receipt.is_file()
                            && receipt.uid() == meta.uid()
                            && receipt.mode() & 0o077 == 0
                            && crate::private_codex_home(&home, meta.uid()),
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

    pub(super) fn launch(&self, claim: &Claim, checkout: &Path) -> Result<Endpoint> {
        let (expected_permission_profile, version, cwd) = match self.config {
            Config::Fake => (
                None,
                "fixture-v1",
                claim.path.to_str().context("non-UTF8 worktree")?,
            ),
            Config::Codex { .. } => (Some("wmcterm-runtime".into()), CODEX_VERSION, "/workspace"),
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
                        if let Some(target) = &claim.review {
                            Operation::ReviewStart {
                                thread: "fake-thread".into(),
                                commit: target.commit.clone(),
                            }
                        } else {
                            Operation::TurnStart {
                                thread: "fake-thread".into(),
                                text: claim.prompt.clone(),
                            }
                        },
                        vec![
                            reply(json!({"turn":{"id":"fake-turn"}})),
                            if claim.review.is_some() {
                                Event::ReviewOutput { thread:"fake-thread".into(),turn:"fake-turn".into(),text:json!({"findings":[],"overall_explanation":"Fake review completed."}).to_string() }
                            } else {
                                Event::Output {
                                    thread: "fake-thread".into(),
                                    turn: "fake-turn".into(),
                                    item: "fake-item".into(),
                                    delta: if claim.definition.role == "planner" {
                                        json!({"steps":["Inspect fixture inputs","Produce the requested change"]}).to_string()
                                    } else {
                                        "Fake provider completed.".into()
                                    },
                                }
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
            } => launch_codex(
                claim,
                checkout,
                plan,
                executable,
                cgroup,
                *port,
                match online_home.as_deref() {
                    Some(home) => ModelTransport::OnlineTrial { home },
                    None => ModelTransport::Synthetic {
                        host_network: *host_network_probe,
                    },
                },
            ),
        }
    }
}

use std::os::unix::fs::OpenOptionsExt;

fn boot_id() -> Result<String> {
    Ok(Uuid::parse_str(fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim())?.to_string())
}

fn reply(result: serde_json::Value) -> Event {
    Event::Reply {
        id: 0,
        result: Ok(result),
    }
}
