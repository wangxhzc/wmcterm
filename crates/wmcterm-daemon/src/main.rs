#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [action, path] = args.as_slice()
        && matches!(action.to_str(), Some("backup"))
    {
        return wmcterm_daemon::maintenance_command("backup", std::path::Path::new(path), false);
    }
    if let [action, path, flag] = args.as_slice() {
        if action == "backup" && flag == "--include-gui-config" {
            return wmcterm_daemon::maintenance_command("backup", std::path::Path::new(path), true);
        }
        if let Some(action @ ("restore" | "restore-gui-config")) = action.to_str()
            && flag == "--confirm"
        {
            return wmcterm_daemon::maintenance_command(action, std::path::Path::new(path), false);
        }
    }
    if let [action, flag] = args.as_slice()
        && action == "acknowledge-restore"
        && flag == "--confirm"
    {
        return wmcterm_daemon::acknowledge_restore();
    }
    if args.len() == 1 && matches!(args[0].to_str(), Some("-V" | "--version")) {
        println!("wmctermd {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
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
                "wmctermd run [--enable-codex CODEX_EXECUTABLE]\nwmctermd backup DIRECTORY [--include-gui-config]\nwmctermd restore|restore-gui-config DIRECTORY --confirm\nwmctermd acknowledge-restore --confirm\nwmctermd doctor | check-host [--exercise] | check-production\nwmctermd codex-account login|logout|status|capabilities CODEX_EXECUTABLE\nWMCTERMD_DATA_DIR selects an absolute private data directory."
            );
            Ok(())
        }
        Some("doctor") if args.len() == 1 => wmcterm_daemon::doctor(),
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
