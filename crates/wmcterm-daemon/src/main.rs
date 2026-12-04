#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!("wmctermd run\nWMCTERMD_DATA_DIR selects an absolute private data directory.");
            Ok(())
        }
        Some("run") | None => wmcterm_daemon::run(),
        _ => anyhow::bail!("usage: wmctermd run"),
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("wmctermd is available on Linux")
}
