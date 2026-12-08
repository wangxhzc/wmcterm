#![cfg(target_os = "linux")]

use anyhow::{Context, Result, bail, ensure};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

mod diff;
pub use diff::{
    Comparison, ConflictResolution, FrozenDiff, ReviewArtifact, WorkflowCommit, WorkflowMerge,
    WorkflowMergeInput, freeze, freeze_workflow_candidate, materialize_review,
    merge_workflow_commits, publish_workflow_commit,
};

const MAX_OUTPUT: u64 = 2 * 1024 * 1024;

fn run(path: &Path, args: &[&OsStr]) -> Result<Vec<u8>> {
    let (bytes, _) = run_with(path, args, &[], MAX_OUTPUT, false)?;
    Ok(bytes)
}

fn run_with(
    path: &Path,
    args: &[&OsStr],
    env: &[(&str, &OsStr)],
    limit: u64,
    truncate: bool,
) -> Result<(Vec<u8>, bool)> {
    run_io(path, args, env, limit, truncate, None)
}

fn run_io(
    path: &Path,
    args: &[&OsStr],
    env: &[(&str, &OsStr)],
    limit: u64,
    truncate: bool,
    input: Option<Vec<u8>>,
) -> Result<(Vec<u8>, bool)> {
    let mut command = Command::new("git");
    command
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.quotePath=false",
            "-C",
        ])
        .arg(path)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().context("start Git")?;
    let collect = |stream: Box<dyn Read + Send>, limit| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            stream.take(limit + 1).read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        })
    };
    let out = collect(Box::new(child.stdout.take().unwrap()), limit);
    let err = collect(Box::new(child.stderr.take().unwrap()), MAX_OUTPUT);
    let input = input.map(|bytes| {
        let mut input = child.stdin.take().unwrap();
        thread::spawn(move || input.write_all(&bytes))
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        // Wait for pipes as well, since a descendant can retain them after Git exits.
        if out.is_finished()
            && err.is_finished()
            && let Some(status) = child.try_wait()?
        {
            break status;
        }
        if Instant::now() >= deadline {
            // The child has not been reaped, so its group ID cannot have been reused.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            bail!("Git command timed out");
        }
        thread::sleep(Duration::from_millis(5));
    };
    let mut out = out
        .join()
        .map_err(|_| anyhow::anyhow!("Git reader failed"))??;
    let err = err
        .join()
        .map_err(|_| anyhow::anyhow!("Git reader failed"))??;
    if truncate && out.len() as u64 > limit && err.len() as u64 <= MAX_OUTPUT {
        out.truncate(limit as usize);
        return Ok((out, true));
    }
    ensure!(
        out.len() as u64 <= limit && err.len() as u64 <= MAX_OUTPUT,
        "Git output exceeds limit"
    );
    if !status.success() {
        return Err(GitCommandFailure {
            code: status.code(),
            stderr: String::from_utf8_lossy(&err).trim().to_owned(),
        }
        .into());
    }
    if let Some(input) = input {
        input
            .join()
            .map_err(|_| anyhow::anyhow!("Git input writer failed"))??;
    }
    Ok((out, false))
}

#[derive(Debug)]
struct GitCommandFailure {
    code: Option<i32>,
    stderr: String,
}
impl std::fmt::Display for GitCommandFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Git failed: {}", self.stderr)
    }
}
impl std::error::Error for GitCommandFailure {}

/// Execute the fixed whitespace/conflict-marker recipe without interpreting project code.
pub fn candidate_diff_check(repo: &Repository, base: &str, candidate: &str) -> Result<i32> {
    ensure!(
        resolve_commit(&repo.root, base)? == base
            && resolve_commit(&repo.root, candidate)? == candidate,
        "expected fixed candidate identities"
    );
    match git(
        &repo.root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--check",
            base,
            candidate,
            "--",
        ],
    ) {
        Ok(_) => Ok(0),
        Err(error) => error
            .downcast_ref::<GitCommandFailure>()
            .and_then(|failure| failure.code)
            .ok_or(error),
    }
}

fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run(path, &args.iter().map(OsStr::new).collect::<Vec<_>>())
}

fn line(mut bytes: Vec<u8>) -> Result<Vec<u8>> {
    ensure!(
        bytes.pop() == Some(b'\n') && !bytes.contains(&b'\n'),
        "ambiguous Git output"
    );
    Ok(bytes)
}

pub fn validate_config(path: &Path) -> Result<()> {
    let keys = git(
        path,
        &[
            "config",
            "--local",
            "--no-includes",
            "--name-only",
            "-z",
            "--list",
        ],
    )?;
    for key in keys.split(|&b| b == 0) {
        let key = String::from_utf8_lossy(key).to_ascii_lowercase();
        ensure!(
            !key.starts_with("filter.")
                && !key.starts_with("include.")
                && !key.starts_with("includeif.")
                && !key.starts_with("extensions.partialclone")
                && !key.starts_with("core.sshcommand")
                && !matches!(key.as_str(), "core.worktree" | "extensions.worktreeconfig"),
            "repository configuration {key} requires review before managed Git operations"
        );
    }
    Ok(())
}

#[derive(Debug)]
pub struct Repository {
    pub root: PathBuf,
    pub common: PathBuf,
    pub identity: String,
    pub object_format: String,
}

pub fn discover(path: &Path) -> Result<Repository> {
    ensure!(
        path.is_absolute() && path.is_dir(),
        "select an absolute Git checkout directory"
    );
    validate_config(path)?;
    let resolve = |flag| -> Result<PathBuf> {
        let bytes = line(git(path, &["rev-parse", "--path-format=absolute", flag])?)?;
        Ok(fs::canonicalize(PathBuf::from(OsString::from_vec(bytes)))?)
    };
    let root = resolve("--show-toplevel")?;
    let common = resolve("--git-common-dir")?;
    let meta = fs::metadata(&common)?;
    let object_format =
        String::from_utf8(line(git(&root, &["rev-parse", "--show-object-format"])?)?)?;
    Ok(Repository {
        root,
        common,
        identity: format!("{}:{}", meta.dev(), meta.ino()),
        object_format,
    })
}

pub fn head_label(path: &Path) -> Result<String> {
    let bytes = line(git(path, &["rev-parse", "--abbrev-ref", "HEAD"])?)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn resolve_commit(path: &Path, reference: &str) -> Result<String> {
    validate_config(path)?;
    let oid = String::from_utf8(line(git(
        path,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )?)?)?;
    ensure!(
        matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid commit ID"
    );
    Ok(oid)
}

#[derive(Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
    pub locked: bool,
}

fn parse_list(bytes: &[u8], separator: u8) -> Result<Vec<Entry>> {
    let mut result = Vec::new();
    let mut entry: Option<Entry> = None;
    for field in bytes.split(|&byte| byte == separator) {
        if field.is_empty() {
            if let Some(entry) = entry.take() {
                ensure!(!entry.head.is_empty(), "missing worktree HEAD");
                result.push(entry);
            }
            continue;
        }
        if let Some(path) = field.strip_prefix(b"worktree ") {
            ensure!(
                entry.is_none() && !path.is_empty(),
                "ambiguous worktree record"
            );
            ensure!(
                separator == 0 || !path.starts_with(b"\""),
                "quoted legacy worktree path"
            );
            let path = PathBuf::from(OsString::from_vec(path.to_vec()));
            ensure!(path.is_absolute(), "relative path in Git worktree list");
            entry = Some(Entry {
                path,
                head: String::new(),
                branch: None,
                locked: false,
            });
        } else {
            let value = entry.as_mut().context("ambiguous legacy worktree list")?;
            if let Some(oid) = field.strip_prefix(b"HEAD ") {
                ensure!(
                    value.head.is_empty()
                        && matches!(oid.len(), 40 | 64)
                        && oid.iter().all(u8::is_ascii_hexdigit),
                    "invalid worktree HEAD"
                );
                value.head = String::from_utf8(oid.to_vec())?;
            } else if let Some(branch) = field.strip_prefix(b"branch ") {
                ensure!(value.branch.is_none(), "duplicate worktree branch");
                value.branch = Some(String::from_utf8(branch.to_vec())?);
            } else if field == b"locked" || field.starts_with(b"locked ") {
                value.locked = true;
            } else if field != b"detached"
                && field != b"prunable"
                && !field.starts_with(b"prunable ")
            {
                bail!("unknown or ambiguous Git worktree record");
            }
        }
    }
    ensure!(
        !result.is_empty() && entry.is_none(),
        "incomplete worktree list"
    );
    Ok(result)
}

pub fn worktrees(path: &Path) -> Result<Vec<Entry>> {
    validate_config(path)?;
    match git(path, &["worktree", "list", "--porcelain", "-z"]) {
        Ok(bytes) => parse_list(&bytes, 0),
        Err(error) if error.to_string().contains("unknown switch `z'") => {
            let entries = parse_list(&git(path, &["worktree", "list", "--porcelain"])?, b'\n')?;
            let repository = discover(path)?;
            // Check the registry as well. A newline in a pathname can resemble a valid field.
            let registry = repository.common.join("worktrees");
            let count = if registry.exists() {
                let mut count = 0;
                for item in fs::read_dir(registry)? {
                    let item = item?;
                    let metadata = fs::symlink_metadata(item.path().join("gitdir"))?;
                    ensure!(
                        metadata.is_file() && metadata.len() <= 16384,
                        "invalid Git worktree registry"
                    );
                    let raw = line(fs::read(item.path().join("gitdir"))?)?;
                    let gitdir = PathBuf::from(OsString::from_vec(raw));
                    let registered = gitdir.parent().context("invalid Git worktree path")?;
                    ensure!(
                        entries.iter().any(|entry| entry.path == registered),
                        "ambiguous legacy Git worktree path"
                    );
                    count += 1;
                }
                count
            } else {
                0
            };
            ensure!(
                entries.len() == count + 1,
                "inconsistent Git worktree registry"
            );
            Ok(entries)
        }
        Err(error) => Err(error),
    }
}

pub fn add(root: &Path, path: &Path, branch_ref: &str, oid: &str) -> Result<()> {
    validate_config(root)?;
    ensure!(
        fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "worktree path is occupied"
    );
    let branch = branch_ref
        .strip_prefix("refs/heads/")
        .context("invalid branch ref")?;
    ensure!(branch.starts_with("wmcterm/"), "invalid managed branch");
    git(root, &["check-ref-format", branch_ref])?;
    ensure!(resolve_commit(root, oid)? == oid, "invalid pinned base");
    run(
        root,
        &[
            "worktree".as_ref(),
            "add".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            "--".as_ref(),
            path.as_os_str(),
            oid.as_ref(),
        ],
    )?;
    Ok(())
}

/// Applies the same read-only preflight used for safe managed-worktree removal.
pub fn worktree_clean(path: &Path) -> Result<bool> {
    validate_config(path)?;
    let status = git(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ],
    )?;
    let index = git(path, &["ls-files", "--stage", "-z"])?;
    let tagged = git(path, &["ls-files", "-v", "-z"])?;
    Ok(status.is_empty()
        && tagged
            .split(|&b| b == 0)
            .filter(|line| !line.is_empty())
            .all(|line| line.starts_with(b"H "))
        && index
            .split(|&b| b == 0)
            .all(|line| !line.starts_with(b"160000 ")))
}

pub fn remove(root: &Path, path: &Path) -> Result<()> {
    let entries = worktrees(root)?;
    let entry = entries
        .iter()
        .find(|entry| entry.path == path)
        .context("worktree missing from Git")?;
    ensure!(!entry.locked, "worktree is locked");
    ensure!(
        worktree_clean(path)?,
        "worktree contains changes or untracked/ignored files"
    );
    run(
        root,
        &[
            "worktree".as_ref(),
            "remove".as_ref(),
            "--".as_ref(),
            path.as_os_str(),
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list_formats() {
        let oid = "0".repeat(40);
        let plain = format!("worktree /tmp/a b\nHEAD {oid}\nbranch refs/heads/main\n\n");
        assert_eq!(
            parse_list(plain.as_bytes(), b'\n').unwrap()[0].path,
            Path::new("/tmp/a b")
        );
        let nul = format!("worktree /tmp/a\nb\0HEAD {oid}\0detached\0\0");
        assert_eq!(
            parse_list(nul.as_bytes(), 0).unwrap()[0].path,
            Path::new("/tmp/a\nb")
        );
        assert!(parse_list(nul.replace('\0', "\n").as_bytes(), b'\n').is_err());
    }
}
