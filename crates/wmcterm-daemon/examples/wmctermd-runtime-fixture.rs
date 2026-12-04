#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    wmcterm_daemon::run_fixture()
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("runtime fixture requires Linux")
}
