#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [group, action, executable] = args.as_slice()
        && group == "codex-account"
    {
        let action = action
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid account action"))?;
        return wmcterm_daemon::account_command(action, std::path::Path::new(executable));
    }
    if let [run, mode, executable] = args.as_slice()
        && run == "run"
        && mode == "--enable-codex"
    {
        return wmcterm_daemon::run_production(std::path::Path::new(executable));
    }
    if let [run, mode, executable, budget] = args.as_slice()
        && run == "run"
        && mode == "--verify-production-codex"
    {
        let budget = budget
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid soft budget"))?
            .parse()?;
        return wmcterm_daemon::run_production_acceptance(std::path::Path::new(executable), budget);
    }
    if let [run, mode, executable, port] = args.as_slice()
        && run == "run"
        && mode == "--verify-local-codex"
    {
        let port = port
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid loopback port"))?
            .parse()?;
        return wmcterm_daemon::run_local_acceptance(std::path::Path::new(executable), port);
    }
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!(
                "wmctermd run [--enable-codex CODEX_EXECUTABLE]\nwmctermd check-host [--exercise] | check-production\nwmctermd codex-account login|logout|status|capabilities CODEX_EXECUTABLE\nWMCTERMD_DATA_DIR selects an absolute private data directory."
            );
            Ok(())
        }
        Some("check-host") => match std::env::args().nth(2).as_deref() {
            None => wmcterm_daemon::check_host(),
            Some("--exercise") => wmcterm_daemon::exercise_host(),
            _ => anyhow::bail!("usage: wmctermd check-host [--exercise]"),
        },
        Some("run") | None if args.len() <= 1 => wmcterm_daemon::run(),
        Some("check-production") if std::env::args_os().nth(2).is_none() => {
            wmcterm_daemon::check_production()
        }
        _ => anyhow::bail!("usage: wmctermd run"),
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("wmctermd is available on Linux")
}
