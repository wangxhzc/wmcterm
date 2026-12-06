//! Headless orchestration components shared by the daemon and isolated fixtures.

#[cfg(target_os = "linux")]
pub mod containment;

#[cfg(target_os = "linux")]
mod recovery;

#[cfg(target_os = "linux")]
mod tasks;

#[cfg(target_os = "linux")]
mod store;

#[cfg(target_os = "linux")]
mod service;

#[cfg(target_os = "linux")]
mod server;

#[cfg(target_os = "linux")]
mod scheduler;

#[cfg(target_os = "linux")]
mod requests;
#[cfg(target_os = "linux")]
mod runner;

#[cfg(target_os = "linux")]
pub fn run() -> anyhow::Result<()> {
    server::run(scheduler::Dispatch::Disabled)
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
pub fn exercise_host() -> anyhow::Result<()> {
    let result = containment::exercise_delegated_service()?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
