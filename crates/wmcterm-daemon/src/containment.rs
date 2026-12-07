//! Linux process ownership for supervised runs. Production also requires
//! independently verified filesystem, credential and network confinement.

use anyhow::{Context, Result, ensure};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Limits {
    pub memory_bytes: u64,
    pub max_processes: u32,
    /// Optional for fixture tests. Production requires CPU quota support.
    pub cpu_millicores: Option<u32>,
}

pub(crate) fn controller_status(path: &Path) -> Result<serde_json::Value> {
    let available = fs::read_to_string(path.join("cgroup.controllers"))
        .context("read cgroup v2 controllers")?;
    let delegated = fs::read_to_string(path.join("cgroup.subtree_control"))
        .context("read cgroup v2 delegation")?;
    let missing = |table: &str| {
        ["cpu", "memory", "pids"]
            .into_iter()
            .filter(|key| !table.split_whitespace().any(|name| name == *key))
            .collect::<Vec<_>>()
    };
    Ok(
        serde_json::json!({"cgroup_v2":true,"unavailable":missing(&available),"not_enabled":missing(&delegated)}),
    )
}

pub(crate) fn validate_delegation(path: &Path) -> Result<()> {
    let status = controller_status(path)?;
    ensure!(
        status["unavailable"] == serde_json::json!([])
            && status["not_enabled"] == serde_json::json!([]),
        "runner CPU, Memory and PIDs delegation required: {status}"
    );
    Ok(())
}

pub(super) fn current_scope() -> Result<PathBuf> {
    let membership = fs::read_to_string("/proc/self/cgroup")?;
    let path = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .context("cgroup v2 membership absent")?;
    Ok(Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/')))
}

pub(crate) fn current_capabilities() -> serde_json::Value {
    current_scope()
        .and_then(|path| {
            let delegated = path.parent().filter(|parent| {
                path.ends_with("supervisor")
                    && parent
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().ends_with(".service"))
            });
            controller_status(delegated.unwrap_or(&path))
        })
        .unwrap_or_else(
            |error| serde_json::json!({"cgroup_v2":false,"probe_error":error.to_string()}),
        )
}

pub(crate) fn read_limits(scope: &Path) -> Result<(String, String, String)> {
    let read =
        |file| Ok::<_, std::io::Error>(fs::read_to_string(scope.join(file))?.trim().to_owned());
    Ok((read("cpu.max")?, read("memory.max")?, read("pids.max")?))
}

/// Exercise the same cgroup setup and process ownership used by the Runner, in
/// a disposable user unit owned by this process. No other cgroup is written.
pub(crate) fn exercise_delegated_service() -> Result<serde_json::Value> {
    let group = current_scope()?.canonicalize()?;
    let uid = unsafe { libc::geteuid() };
    let parent = group
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing service cgroup name")?;
    ensure!(
        uid != 0
            && parent.starts_with("wmcterm-verify-")
            && parent.ends_with(".service")
            && fs::metadata(&group)?.uid() == uid
            && fs::metadata(group.join("cgroup.subtree_control"))?.uid() == uid,
        "run inside a disposable wmcterm-verify-*.service delegated to the current ordinary user"
    );
    let members = fs::read_to_string(group.join("cgroup.procs"))?;
    ensure!(
        members.trim() == std::process::id().to_string(),
        "verification service contains other processes"
    );
    let initial = controller_status(&group)?;
    ensure!(
        initial["unavailable"] == serde_json::json!([]),
        "missing delegated controller: {initial}"
    );
    let supervisor = group.join("supervisor");
    fs::create_dir(&supervisor).context("create supervisor leaf cgroup")?;
    fs::write(supervisor.join("cgroup.procs"), b"0").context("place supervisor in leaf cgroup")?;
    fs::write(group.join("cgroup.subtree_control"), b"+cpu +memory +pids")
        .context("enable delegated CPU, Memory and PIDs")?;
    validate_delegation(&group)?;
    let mut process = ContainedProcess::spawn(
        &group,
        Command::new("/usr/bin/true"),
        &Limits {
            memory_bytes: 32 * 1024 * 1024,
            max_processes: 8,
            cpu_millicores: Some(200),
        },
    )?;
    let (cpu, memory, pids) = read_limits(process.scope_path())?;
    let limits = serde_json::json!({"uid":uid,"cpu_max":cpu,"memory_max":memory,"pids_max":pids});
    ensure!(
        process.child_mut().wait()?.success(),
        "verification child failed"
    );
    process.stop(Duration::from_secs(2))?;
    drop(process);
    Ok(limits)
}

struct Scope {
    path: PathBuf,
}

impl Scope {
    fn stop_at(path: &Path, grace: Duration) -> Result<()> {
        fs::write(path.join("cgroup.kill"), "1").context("terminate cgroup process tree")?;
        let deadline = Instant::now() + grace;
        loop {
            let events = fs::read_to_string(path.join("cgroup.events"))?;
            if events.lines().any(|line| line == "populated 0") {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "cgroup emptiness was not verified"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub(crate) fn recover_scope(path: &Path, grace: Duration) -> Result<()> {
    Scope::stop_at(path, grace)?;
    fs::remove_dir(path)?;
    Ok(())
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = Self::stop_at(&self.path, Duration::from_secs(2));
        let _ = fs::remove_dir(&self.path);
    }
}

pub struct ContainedProcess {
    child: Child,
    scope: Scope,
}

impl ContainedProcess {
    pub fn spawn(parent: &Path, command: Command, limits: &Limits) -> Result<Self> {
        Self::spawn_for(parent, command, limits, uuid::Uuid::new_v4())
    }

    pub fn spawn_for(
        parent: &Path,
        mut command: Command,
        limits: &Limits,
        id: uuid::Uuid,
    ) -> Result<Self> {
        ensure!(
            limits.memory_bytes > 0 && limits.max_processes > 0,
            "invalid resource limits"
        );
        let parent = fs::canonicalize(parent)?;
        ensure!(
            parent.starts_with("/sys/fs/cgroup") && parent != Path::new("/sys/fs/cgroup"),
            "expected a dedicated cgroup v2 subtree"
        );
        let cname = std::ffi::CString::new(parent.as_os_str().as_bytes())?;
        // SAFETY: cname is NUL-terminated and stat points to writable storage.
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        ensure!(
            unsafe { libc::statfs(cname.as_ptr(), stat.as_mut_ptr()) } == 0,
            "unable to inspect cgroup mount"
        );
        ensure!(
            unsafe { stat.assume_init() }.f_type == libc::CGROUP2_SUPER_MAGIC,
            "expected cgroup v2"
        );
        let path = parent.join(format!("wmcterm-run-{id}"));
        fs::create_dir(&path).context("create delegated cgroup")?;
        let scope = Scope { path };
        fs::write(
            scope.path.join("memory.max"),
            limits.memory_bytes.to_string(),
        )
        .context("apply memory quota")?;
        fs::write(scope.path.join("memory.swap.max"), "0").context("disable swap for quota")?;
        fs::write(
            scope.path.join("pids.max"),
            limits.max_processes.to_string(),
        )
        .context("apply PID quota")?;
        if let Some(cpu) = limits.cpu_millicores {
            ensure!(cpu > 0, "invalid CPU quota");
            fs::write(
                scope.path.join("cpu.max"),
                format!("{} 100000", u64::from(cpu) * 100),
            )
            .context("apply CPU quota")?;
        }
        let _kill = open_cgroup(&scope.path, "cgroup.kill")?;
        let membership = open_cgroup(&scope.path, "cgroup.procs")?;

        // SAFETY: the child only performs async-signal-safe syscalls before exec.
        // The new task joins the target cgroup before any fixture code executes.
        unsafe {
            command.pre_exec(move || {
                if libc::syscall(
                    libc::SYS_close_range,
                    3_u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) != 0
                    || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || libc::write(membership.as_raw_fd(), c"0".as_ptr().cast(), 1) != 1
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().context("launch cgroup-contained process")?;
        Ok(Self { child, scope })
    }

    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    pub fn stop(&mut self, grace: Duration) -> Result<std::process::ExitStatus> {
        Scope::stop_at(&self.scope.path, grace)?;
        self.child.wait().context("reap contained process")
    }

    pub fn scope_path(&self) -> &Path {
        &self.scope.path
    }
}

fn open_cgroup(path: &Path, file: &str) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .open(path.join(file))
        .with_context(|| format!("missing writable {file} in delegated cgroup"))
}

impl Drop for ContainedProcess {
    fn drop(&mut self) {
        let _ = self.stop(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    #[test]
    #[ignore = "requires a private delegated cgroup, memory and pids controllers"]
    fn fixture_process_tree_is_reaped() {
        let root = PathBuf::from(std::env::var_os("WMCTERM_TEST_CGROUP").unwrap());
        let limits = Limits {
            memory_bytes: 32 * 1024 * 1024,
            max_processes: 8,
            cpu_millicores: None,
        };
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sleep 60 & printf '%s\\n' \"$!\"; wait"])
            .stdout(Stdio::piped());
        let mut process = ContainedProcess::spawn(&root, command, &limits).unwrap();
        let mut grandchild = String::new();
        BufReader::new(process.child_mut().stdout.take().unwrap())
            .read_line(&mut grandchild)
            .unwrap();
        let grandchild: u32 = grandchild.trim().parse().unwrap();
        let members = fs::read_to_string(process.scope.path.join("cgroup.procs")).unwrap();
        assert!(members.lines().any(|pid| pid == grandchild.to_string()));
        assert_eq!(
            fs::read_to_string(process.scope.path.join("pids.max"))
                .unwrap()
                .trim(),
            "8"
        );
        assert_eq!(
            fs::read_to_string(process.scope.path.join("memory.max"))
                .unwrap()
                .trim(),
            "33554432"
        );
        process.stop(Duration::from_secs(2)).unwrap();
        assert!(
            fs::read_to_string(process.scope.path.join("cgroup.events"))
                .unwrap()
                .lines()
                .any(|line| line == "populated 0")
        );
    }
    #[test]
    #[ignore = "requires a private delegated cgroup and host resource controllers"]
    fn fixture_resource_limits_are_enforced() {
        let root = PathBuf::from(std::env::var_os("WMCTERM_TEST_CGROUP").unwrap());
        let cpu = (std::env::var_os("WMCTERM_TEST_CGROUP_CPU").as_deref()
            == Some(std::ffi::OsStr::new("1")))
        .then_some(200);
        let limits = Limits {
            memory_bytes: 32 * 1024 * 1024,
            max_processes: 8,
            cpu_millicores: cpu,
        };

        let mut memory = Command::new("/usr/bin/python3");
        memory.args([
            "-I",
            "-c",
            "x = bytearray(64 * 1024 * 1024); x[::4096] = b'X' * (len(x)//4096)",
        ]);
        let mut memory = ContainedProcess::spawn(&root, memory, &limits).unwrap();
        let _ = memory.child_mut().wait().unwrap();
        let peak = fs::read_to_string(memory.scope.path.join("memory.peak"))
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap();
        assert!(counter(&memory.scope.path, "memory.events", "max") > 0);
        assert!(
            peak <= limits.memory_bytes + 4096,
            "memory.peak {peak} exceeded the charge ceiling"
        );

        let mut pids = Command::new("/usr/bin/python3");
        pids.args([
            "-I",
            "-c",
            r#"
import errno, os, time
children = []
try:
    for _ in range(8):
        try:
            child = os.fork()
        except OSError as error:
            assert error.errno == errno.EAGAIN
            break
        if child == 0:
            time.sleep(1)
            os._exit(0)
        children.append(child)
    else:
        raise AssertionError("pids ceiling not enforced")
finally:
    for child in children:
        os.waitpid(child, 0)
"#,
        ]);
        let mut pids = ContainedProcess::spawn(&root, pids, &limits).unwrap();
        assert!(pids.child_mut().wait().unwrap().success());
        assert!(counter(&pids.scope.path, "pids.events", "max") > 0);

        if cpu.is_some() {
            let mut spin = Command::new("/usr/bin/python3");
            spin.args([
                "-I",
                "-c",
                "import time; end=time.monotonic()+0.8
while time.monotonic()<end: pass",
            ]);
            let mut spin = ContainedProcess::spawn(&root, spin, &limits).unwrap();
            assert!(spin.child_mut().wait().unwrap().success());
            assert_eq!(
                fs::read_to_string(spin.scope.path.join("cpu.max"))
                    .unwrap()
                    .trim(),
                "20000 100000"
            );
            assert!(counter(&spin.scope.path, "cpu.stat", "nr_throttled") > 0);
        }
    }

    fn counter(scope: &Path, file: &str, name: &str) -> u64 {
        let data = fs::read_to_string(scope.join(file)).unwrap();
        data.lines()
            .find_map(|line| {
                let (key, value) = line.split_once(' ')?;
                (key == name).then(|| value.parse().unwrap())
            })
            .expect("cgroup counter available")
    }
}
