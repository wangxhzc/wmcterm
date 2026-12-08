//! Headless orchestration components shared by the daemon and isolated fixtures.

#[cfg(target_os = "linux")]
pub mod containment;

#[cfg(target_os = "linux")]
mod diff;
#[cfg(target_os = "linux")]
mod recovery;
#[cfg(target_os = "linux")]
mod review;

#[cfg(target_os = "linux")]
mod tasks;

#[cfg(target_os = "linux")]
mod schedules;
#[cfg(target_os = "linux")]
mod workflow_integration;
#[cfg(target_os = "linux")]
mod workflow_runtime;
#[cfg(target_os = "linux")]
mod workflows;

#[cfg(target_os = "linux")]
mod sandbox_runtime;

#[cfg(target_os = "linux")]
mod test_recipe;

#[cfg(target_os = "linux")]
mod workflow_files;

#[cfg(target_os = "linux")]
mod store;

#[cfg(target_os = "linux")]
mod maintenance;
#[cfg(target_os = "linux")]
pub use maintenance::{acknowledge_restore, command as maintenance_command, doctor};

#[cfg(target_os = "linux")]
mod service;

#[cfg(target_os = "linux")]
mod server;

#[cfg(target_os = "linux")]
mod scheduler;

#[cfg(target_os = "linux")]
mod account;
#[cfg(target_os = "linux")]
mod requests;
#[cfg(target_os = "linux")]
mod runner;

#[cfg(target_os = "linux")]
pub use account::account_command;

#[cfg(target_os = "linux")]
pub fn run() -> anyhow::Result<()> {
    server::run(scheduler::Dispatch::Disabled)
}

#[cfg(target_os = "linux")]
pub fn run_production(executable: &std::path::Path) -> anyhow::Result<()> {
    let host = runner::codex_launcher::ProductionLauncher::prepare(executable, None)?;
    server::run(scheduler::Dispatch::Production(std::sync::Arc::new(host)))
}

#[cfg(target_os = "linux")]
pub fn run_production_acceptance(executable: &std::path::Path, budget: u64) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(budget, 20_000 | 50_000),
        "unsupported one-shot soft budget"
    );
    let host = runner::codex_launcher::ProductionLauncher::prepare(executable, Some(budget))?;
    server::run(scheduler::Dispatch::Production(std::sync::Arc::new(host)))
}

#[cfg(target_os = "linux")]
pub fn run_local_acceptance(executable: &std::path::Path, port: u16) -> anyhow::Result<()> {
    let host = runner::codex_launcher::LocalAcceptance::prepare(executable, port)?;
    server::run(scheduler::Dispatch::LocalAcceptance(std::sync::Arc::new(
        host,
    )))
}

#[cfg(all(target_os = "linux", feature = "runtime-fixture"))]
pub fn run_fixture() -> anyhow::Result<()> {
    let host = runner::FixtureHost::from_args()?;
    server::run(scheduler::Dispatch::Fixture(std::sync::Arc::new(host)))
}

#[cfg(target_os = "linux")]
pub fn check_host() -> anyhow::Result<()> {
    let status = containment::current_capabilities();
    println!("{}", serde_json::to_string_pretty(&status)?);
    anyhow::ensure!(
        status["cgroup_v2"] == true
            && status["unavailable"] == serde_json::json!([])
            && status["not_enabled"] == serde_json::json!([]),
        "runner resource delegation is unavailable"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn check_production() -> anyhow::Result<()> {
    let uid = unsafe { libc::geteuid() };
    let host = containment::current_capabilities();
    let home = wmcterm_orchestration::data_dir()?.join("codex-home");
    let mut blockers = Vec::new();
    if maintenance::restore_requires_readmission(
        home.parent().expect("codex home has a data parent"),
    )? {
        blockers.push("restore_requires_readmission".into());
    }
    if uid == 0 {
        blockers.push("ordinary_user_required".into());
    }
    if host["cgroup_v2"] != true
        || host["unavailable"] != serde_json::json!([])
        || host["not_enabled"] != serde_json::json!([])
    {
        blockers.push("resource_delegation_unavailable".into());
    }
    if let Err(error) = sandbox_runtime::SandboxRuntime::probe() {
        blockers.push(error.to_string());
    }
    if !private_codex_home(&home, uid) {
        blockers.push("dedicated_codex_home_unverified".into());
    }
    if !std::env::var("WMCTERMD_CODEX_HTTPS_PROXY")
        .is_ok_and(|route| runner::codex_launcher::loopback_proxy_port(&route).is_ok())
    {
        blockers.push("production_model_route_unconfigured".into());
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "uid":uid,"dispatch_enabled":false,"eligible":blockers.is_empty(),"blockers":blockers,"host_resources":host
        }))?
    );
    anyhow::ensure!(
        blockers.is_empty(),
        "production background execution is gated"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn private_codex_home(home: &std::path::Path, uid: u32) -> bool {
    use std::{fs, os::unix::fs::MetadataExt};
    home.canonicalize().is_ok_and(|path| path == home)
        && fs::symlink_metadata(home)
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
        && fs::symlink_metadata(home.join("auth.json")).is_ok_and(|meta| {
            meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0 && meta.nlink() == 1
        })
}

#[cfg(target_os = "linux")]
pub fn exercise_host() -> anyhow::Result<()> {
    let result = containment::exercise_delegated_service()?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
