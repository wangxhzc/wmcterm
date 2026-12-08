//! Bind sandbox execution to the product runtime selected during packaging.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) struct SandboxRuntime(File);

impl SandboxRuntime {
    pub(crate) fn open() -> Result<Self> {
        let digest = option_env!("WMCTERM_BWRAP_SHA256").context("sandbox_runtime_not_packaged")?;
        let daemon = std::env::current_exe().context("sandbox_runtime_path_unavailable")?;
        let path = daemon.with_file_name("wmcterm-bwrap");
        Self::verify(&path, digest)
    }

    fn verify(path: &Path, digest: &str) -> Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .context("sandbox_runtime_open_failed")?;
        let info = file.metadata().context("sandbox_runtime_metadata_failed")?;
        // SAFETY: geteuid has no pointer arguments or memory side effects.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            info.is_file()
                && info.nlink() == 1
                && (info.uid() == 0 || info.uid() == uid)
                && info.mode() & 0o7022 == 0
                && info.mode() & 0o111 != 0
                && info.len() <= 512 * 1024,
            "sandbox_runtime_unsafe_identity"
        );
        // SAFETY: the name is NUL-terminated and a successful call returns a
        // new owned descriptor. A host that prohibits it fails closed.
        let fd = unsafe {
            libc::memfd_create(
                c"wmcterm-bwrap".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING | libc::MFD_EXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("sandbox_runtime_snapshot_failed");
        }
        let mut snapshot = unsafe { File::from_raw_fd(fd) };
        let bytes = io::copy(&mut (&mut file).take(info.len() + 1), &mut snapshot)
            .context("sandbox_runtime_read_failed")?;
        // Freeze the executable bytes before checking them. The installation
        // file can still be upgraded or edited without affecting this launch.
        let seals = libc::F_SEAL_WRITE
            | libc::F_SEAL_SHRINK
            | libc::F_SEAL_GROW
            | libc::F_SEAL_EXEC
            | libc::F_SEAL_SEAL;
        if unsafe { libc::fchmod(fd, 0o500) } != 0
            || unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } != 0
        {
            return Err(io::Error::last_os_error()).context("sandbox_runtime_seal_failed");
        }
        snapshot.rewind().context("sandbox_runtime_read_failed")?;
        let mut hash = Sha256::new();
        io::copy(&mut snapshot, &mut hash).context("sandbox_runtime_read_failed")?;
        ensure!(
            bytes == info.len() && format!("{:x}", hash.finalize()) == digest,
            "sandbox_runtime_digest_mismatch"
        );
        Ok(Self(snapshot))
    }

    pub(crate) fn command(&self) -> Command {
        // The caller retains this descriptor through spawn. Linux opens the
        // sealed snapshot for exec before processing close-on-exec descriptors.
        let mut command = Command::new(format!("/proc/self/fd/{}", self.0.as_raw_fd()));
        command.env_clear();
        command
    }

    pub(crate) fn probe() -> Result<()> {
        let runtime = Self::open()?;
        let mut command = runtime.command();
        // SAFETY: the child invokes prctl and returns without allocating.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        let mut child = command
            .args([
                "--unshare-user",
                "--unshare-pid",
                "--unshare-net",
                "--unshare-ipc",
                "--new-session",
                "--die-with-parent",
                "--cap-drop",
                "ALL",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib64",
                "/lib64",
                "--",
                "/usr/bin/true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("sandbox_runtime_probe_launch_failed")?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child
                .try_wait()
                .context("sandbox_runtime_probe_wait_failed")?
            {
                ensure!(status.success(), "sandbox_runtime_host_incompatible");
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("sandbox_runtime_probe_timeout");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn rejects_replaced_linked_or_writable_runtime() -> Result<()> {
        let root = std::env::temp_dir().join(format!("wmcterm-runtime-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root)?;
        let result = (|| {
            let path = root.join("runtime");
            let link = root.join("link");
            fs::write(&path, b"synthetic identity")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            let expected = format!("{:x}", Sha256::digest(b"synthetic identity"));
            let SandboxRuntime(mut snapshot) = SandboxRuntime::verify(&path, &expected)?;
            fs::write(&path, b"replacement bytes")?;
            snapshot.rewind()?;
            let mut copied = Vec::new();
            snapshot.read_to_end(&mut copied)?;
            assert_eq!(copied, b"synthetic identity");
            assert!(snapshot.write_all(b"edited snapshot").is_err());
            assert!(SandboxRuntime::verify(&path, &expected).is_err());
            fs::write(&path, b"synthetic identity")?;
            symlink(&path, &link)?;
            assert!(SandboxRuntime::verify(&link, &expected).is_err());
            fs::remove_file(&link)?;
            fs::hard_link(&path, &link)?;
            assert!(SandboxRuntime::verify(&path, &expected).is_err());
            fs::remove_file(&link)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o775))?;
            assert!(SandboxRuntime::verify(&path, &expected).is_err());
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            fs::write(&path, b"replacement bytes")?;
            assert!(SandboxRuntime::verify(&path, &expected).is_err());
            Ok(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
}
