#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!(
                "wmctermd run | check-host [--exercise] | check-production\nWMCTERMD_DATA_DIR selects an absolute private data directory."
            );
            Ok(())
        }
        Some("check-host") => match std::env::args().nth(2).as_deref() {
            None => wmcterm_daemon::check_host(),
            Some("--exercise") => wmcterm_daemon::exercise_host(),
            _ => anyhow::bail!("usage: wmctermd check-host [--exercise]"),
        },
        Some("run") | None => wmcterm_daemon::run(),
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
