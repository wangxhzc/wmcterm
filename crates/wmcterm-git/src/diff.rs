//! Freeze Git comparisons using disposable index and object directories.

use super::{Repository, git, line, resolve_commit, run_io, run_with};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Component, Path},
    time::{Duration, Instant},
};

const MAX_FILES: usize = 256;
const MAX_PATCH_PER_FILE: usize = 96 * 1024;
const MAX_PATCH_TOTAL: usize = 2 * 1024 * 1024;
const MAX_CHANGED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REVIEW_PACK: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
pub enum Comparison {
    Base,
    Staged,
    Unstaged,
}

pub struct FrozenDiff {
    pub head_oid: String,
    pub index_oid: String,
    pub working_oid: String,
    pub old_oid: String,
    pub new_oid: String,
    pub untracked: Vec<Vec<u8>>,
    pub files: Vec<Change>,
    pub review: Option<ReviewArtifact>,
}

pub struct ReviewArtifact {
    pub commit_oid: String,
    pub pack: Vec<u8>,
}

pub struct Change {
    pub path: Vec<u8>,
    pub old_path: Option<Vec<u8>>,
    pub status: String,
    pub old_mode: String,
    pub new_mode: String,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub binary: bool,
    pub untracked: bool,
    pub truncated: bool,
    pub patch: Vec<u8>,
}

fn path(bytes: &[u8]) -> Result<&Path> {
    let path = Path::new(OsStr::from_bytes(bytes));
    ensure!(
        !bytes.is_empty()
            && !path.is_absolute()
            && path
                .components()
                .all(|item| matches!(item, Component::Normal(name) if name != ".git")),
        "unsafe Git change path"
    );
    Ok(path)
}

fn alternate(objects: &Path) -> OsString {
    // Git accepts one C-quoted entry, including paths with a colon.
    let mut value = vec![b'"'];
    for byte in objects.as_os_str().as_bytes() {
        match byte {
            b'\\' | b'"' => {
                value.push(b'\\');
                value.push(*byte);
            }
            b'\n' => value.extend(b"\\n"),
            b'\r' => value.extend(b"\\r"),
            b'\t' => value.extend(b"\\t"),
            byte => value.push(*byte),
        }
    }
    value.push(b'"');
    OsString::from_vec(value)
}

fn copy_index(source: &Path, target: &Path) -> Result<()> {
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(target)?;
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)?;
    let meta = input.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_CHANGED_BYTES,
        "unsupported Git index size or type"
    );
    ensure!(
        io::copy(&mut input, &mut output)? == meta.len(),
        "Git index changed during capture"
    );
    Ok(())
}

fn oid(bytes: Vec<u8>) -> Result<String> {
    let bytes = line(bytes)?;
    ensure!(
        matches!(bytes.len(), 40 | 64) && bytes.iter().all(u8::is_ascii_hexdigit),
        "invalid Git tree identity"
    );
    Ok(String::from_utf8(bytes)?)
}

fn paths(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    ensure!(
        bytes.is_empty() || bytes.ends_with(&[0]),
        "invalid NUL-delimited Git paths"
    );
    bytes
        .split_inclusive(|b| *b == 0)
        .map(|record| &record[..record.len() - 1])
        .map(|bytes| {
            path(bytes)?;
            Ok(bytes.to_vec())
        })
        .collect()
}

pub fn freeze(
    repo: &Repository,
    base: &str,
    comparison: Comparison,
    include_untracked: bool,
    review_artifact: bool,
    scratch: &Path,
) -> Result<FrozenDiff> {
    let started = Instant::now();
    let base = resolve_commit(&repo.root, base)?;
    let head = resolve_commit(&repo.root, "HEAD")?;
    let index_path = line(git(
        &repo.root,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?)?;
    let source_index = Path::new(OsStr::from_bytes(&index_path));
    ensure!(source_index.is_absolute(), "Git index path is not absolute");
    let objects = scratch.join("objects");
    fs::DirBuilder::new().mode(0o700).create(&objects)?;
    let original_objects = alternate(&repo.common.join("objects"));
    let indexed = scratch.join("indexed");
    let working = scratch.join("working");
    let verify = scratch.join("verify");
    let environment = |index: &Path| {
        [
            ("GIT_INDEX_FILE", index.as_os_str().to_owned()),
            ("GIT_OBJECT_DIRECTORY", objects.as_os_str().to_owned()),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", original_objects.clone()),
            ("GIT_LITERAL_PATHSPECS", OsString::from("1")),
        ]
    };
    let invoke = |index: &Path, args: &[&OsStr], limit, truncate| {
        ensure!(
            started.elapsed() < Duration::from_secs(45),
            "Diff capture timed out"
        );
        let owned = environment(index);
        let env = owned
            .each_ref()
            .map(|(key, value)| (*key, value.as_os_str()));
        let mut isolated = vec![OsStr::new("-c"), OsStr::new("core.splitIndex=false")];
        isolated.extend_from_slice(args);
        run_with(&repo.root, &isolated, &env, limit, truncate)
    };
    let run = |index: &Path, args: &[&str]| {
        invoke(
            index,
            &args.iter().map(OsStr::new).collect::<Vec<_>>(),
            super::MAX_OUTPUT,
            false,
        )
        .map(|(bytes, _)| bytes)
    };

    let untracked = paths(&git(
        &repo.root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?)?;
    let mut changed = paths(&git(&repo.root, &["ls-files", "--modified", "-z"])?)?;
    ensure!(
        changed.len() + untracked.len() <= MAX_FILES,
        "Diff working tree change count exceeds limit"
    );
    if include_untracked {
        changed.extend(untracked.iter().cloned());
    }
    let mut bytes = 0u64;
    for name in &changed {
        match fs::symlink_metadata(repo.root.join(path(name)?)) {
            Ok(meta) if meta.is_file() || meta.is_symlink() => {
                bytes = bytes.saturating_add(meta.len());
                ensure!(
                    bytes <= MAX_CHANGED_BYTES,
                    "Diff captured inputs exceed byte limit"
                );
            }
            Ok(meta) if meta.is_dir() => {} // Tracked gitlinks are recorded as objects.
            Ok(_) => bail!("unsupported file type in Diff capture"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    copy_index(source_index, &indexed)?;
    let index_oid = oid(run(&indexed, &["write-tree"])?)?;
    let build = |target: &Path| -> Result<(String, String)> {
        copy_index(source_index, target)?;
        let source = oid(run(target, &["write-tree"])?)?;
        run(target, &["add", "-u", "--", "."])?;
        if include_untracked && !untracked.is_empty() {
            let mut args: Vec<_> = ["add", "--"].into_iter().map(OsStr::new).collect();
            args.extend(untracked.iter().map(|b| OsStr::from_bytes(b)));
            invoke(target, &args, super::MAX_OUTPUT, false)?;
        }
        Ok((source, oid(run(target, &["write-tree"])?)?))
    };
    let (working_index, working_oid) = build(&working)?;
    ensure!(index_oid == working_index, "diff_content_changed");
    let (old, new) = match comparison {
        Comparison::Base => (&base, &working_oid),
        Comparison::Staged => (&head, &index_oid),
        Comparison::Unstaged => (&index_oid, &working_oid),
    };
    let args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=dirty",
        "--find-renames",
        "-l256",
    ];
    let mut raw_args = args.to_vec();
    raw_args.extend(["--raw", "-z", "--no-abbrev", old, new, "--"]);
    let raw = run(&working, &raw_args)?;
    let mut stat_args = args.to_vec();
    stat_args.extend(["--numstat", "-z", old, new, "--"]);
    let stats = stats(&run(&working, &stat_args)?)?;
    let untracked_set: HashSet<&[u8]> = untracked.iter().map(Vec::as_slice).collect();
    let mut files = changes(&raw)?;
    let mut patch_remaining = MAX_PATCH_TOTAL;
    for file in &mut files {
        let (additions, deletions) = stats
            .get(&file.path)
            .copied()
            .context("missing Git line counts")?;
        file.additions = additions;
        file.deletions = deletions;
        file.binary = additions.is_none() && deletions.is_none();
        file.untracked = untracked_set.contains(file.path.as_slice());
        if file.binary {
            continue;
        }
        let mut patch_args: Vec<_> = args.iter().map(OsStr::new).collect();
        patch_args.extend(
            ["--patch", "--no-color", "--unified=3", old, new, "--"]
                .into_iter()
                .map(OsStr::new),
        );
        if let Some(old_path) = &file.old_path {
            patch_args.push(OsStr::from_bytes(old_path));
        }
        patch_args.push(OsStr::from_bytes(&file.path));
        let limit = patch_remaining.min(MAX_PATCH_PER_FILE);
        if limit == 0 {
            file.truncated = true;
        } else {
            let (patch, truncated) = invoke(&working, &patch_args, limit as u64, true)?;
            patch_remaining -= patch.len();
            file.patch = patch;
            file.truncated = truncated;
        }
    }
    let (verify_index, verify_working) = build(&verify)?;
    ensure!(
        index_oid == verify_index
            && working_oid == verify_working
            && resolve_commit(&repo.root, "HEAD")? == head
            && paths(&git(
                &repo.root,
                &["ls-files", "--others", "--exclude-standard", "-z"]
            )?)? == untracked,
        "diff_content_changed"
    );
    let review = if review_artifact
        && matches!(comparison, Comparison::Base)
        && (include_untracked || untracked.is_empty())
    {
        let owned = environment(&working);
        let env = owned
            .each_ref()
            .map(|(key, value)| (*key, value.as_os_str()));
        make_review_artifact(repo, &env, old, new).ok()
    } else {
        None
    };
    Ok(FrozenDiff {
        old_oid: old.clone(),
        new_oid: new.clone(),
        head_oid: head,
        index_oid,
        working_oid,
        untracked,
        files,
        review,
    })
}

fn make_review_artifact(
    repo: &Repository,
    env: &[(&str, &OsStr)],
    old: &str,
    new: &str,
) -> Result<ReviewArtifact> {
    let mut env = env.to_vec();
    for (key, value) in [
        ("GIT_AUTHOR_NAME", "wmcterm"),
        ("GIT_AUTHOR_EMAIL", "snapshot@wmcterm.invalid"),
        ("GIT_COMMITTER_NAME", "wmcterm"),
        ("GIT_COMMITTER_EMAIL", "snapshot@wmcterm.invalid"),
        ("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z"),
        ("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z"),
    ] {
        env.push((key, OsStr::new(value)));
    }
    let run = |args: &[&str], limit, input| {
        run_io(
            &repo.root,
            &args.iter().map(OsStr::new).collect::<Vec<_>>(),
            &env,
            limit,
            false,
            input,
        )
        .map(|(bytes, _)| bytes)
    };
    // Cap the expanded objects as well as the compressed pack and avoid source history.
    for tree in [old, new] {
        let listing = run(&["ls-tree", "-rlz", tree], super::MAX_OUTPUT, None)?;
        let mut entries = 0;
        let mut size = 0u64;
        for line in listing.split_inclusive(|byte| *byte == 0) {
            let header = line
                .split(|b| *b == b'\t')
                .next()
                .context("missing review tree header")?;
            if let Some(len) = std::str::from_utf8(header)?
                .split_ascii_whitespace()
                .last()
                .and_then(|part| part.parse::<u64>().ok())
            {
                size = size.saturating_add(len);
            }
            entries += 1;
            ensure!(
                entries <= 8192 && size <= MAX_CHANGED_BYTES,
                "review object limits exceeded"
            );
        }
    }
    let old_tree = oid(run(
        &["rev-parse", "--verify", &format!("{old}^{{tree}}")],
        super::MAX_OUTPUT,
        None,
    )?)?;
    let base = oid(run(
        &[
            "-c",
            "commit.gpgSign=false",
            "commit-tree",
            &old_tree,
            "-m",
            "wmcterm review base",
        ],
        super::MAX_OUTPUT,
        None,
    )?)?;
    let commit = oid(run(
        &[
            "-c",
            "commit.gpgSign=false",
            "commit-tree",
            new,
            "-p",
            &base,
            "-m",
            "wmcterm review snapshot",
        ],
        super::MAX_OUTPUT,
        None,
    )?)?;
    let pack = run(
        &[
            "pack-objects",
            "--stdout",
            "--revs",
            "--quiet",
            "--threads=1",
        ],
        MAX_REVIEW_PACK,
        Some(format!("{commit}\n").into_bytes()),
    )?;
    ensure!(pack.starts_with(b"PACK"), "invalid review pack");
    Ok(ReviewArtifact {
        commit_oid: commit,
        pack,
    })
}

pub fn materialize_review(checkout: &Path, commit: &str, pack: Vec<u8>) -> Result<()> {
    let format = match commit.len() {
        40 => "sha1",
        64 => "sha256",
        _ => bail!("invalid review commit identity"),
    };
    ensure!(
        commit.bytes().all(|byte| byte.is_ascii_hexdigit())
            && pack.len() as u64 <= MAX_REVIEW_PACK
            && pack.starts_with(b"PACK"),
        "invalid review pack"
    );
    fs::DirBuilder::new().mode(0o700).create(checkout)?;
    git(
        checkout,
        &[
            "init",
            "--quiet",
            "--template=",
            &format!("--object-format={format}"),
        ],
    )?;
    run_io(
        checkout,
        &[
            OsStr::new("index-pack"),
            OsStr::new("--stdin"),
            OsStr::new("--strict"),
        ],
        &[],
        super::MAX_OUTPUT,
        false,
        Some(pack),
    )?;
    git(checkout, &["checkout", "--quiet", "--detach", commit, "--"])?;
    ensure!(
        resolve_commit(checkout, "HEAD")? == commit,
        "review checkout identity changed"
    );
    Ok(())
}

fn changes(raw: &[u8]) -> Result<Vec<Change>> {
    ensure!(
        raw.is_empty() || raw.ends_with(&[0]),
        "missing raw Diff terminator"
    );
    let mut records = raw
        .split_inclusive(|b| *b == 0)
        .map(|record| &record[..record.len() - 1]);
    let mut files = Vec::new();
    while let Some(record) = records.next() {
        let header = std::str::from_utf8(record)?
            .strip_prefix(':')
            .context("invalid raw Diff header")?;
        let columns: Vec<_> = header.split_ascii_whitespace().collect();
        ensure!(
            columns.len() == 5 && files.len() < MAX_FILES,
            "invalid or oversized Diff file list"
        );
        let first = records.next().context("missing Diff path")?;
        path(first)?;
        let status = columns[4];
        let (old_path, name) = if status.starts_with(['R', 'C']) {
            (
                Some(first.to_vec()),
                records.next().context("missing rename destination")?,
            )
        } else {
            (None, first)
        };
        path(name)?;
        files.push(Change {
            path: name.to_vec(),
            old_path,
            status: status.into(),
            old_mode: columns[0].into(),
            new_mode: columns[1].into(),
            additions: None,
            deletions: None,
            binary: false,
            untracked: false,
            truncated: false,
            patch: Vec::new(),
        });
    }
    Ok(files)
}

type Counts = HashMap<Vec<u8>, (Option<u64>, Option<u64>)>;
fn stats(raw: &[u8]) -> Result<Counts> {
    ensure!(
        raw.is_empty() || raw.ends_with(&[0]),
        "missing numstat terminator"
    );
    let mut records = raw
        .split_inclusive(|b| *b == 0)
        .map(|record| &record[..record.len() - 1]);
    let mut output = HashMap::new();
    while let Some(record) = records.next() {
        let mut header = record.splitn(3, |b| *b == b'\t');
        let count = |v: Option<&[u8]>| -> Result<Option<u64>> {
            let v = v.context("invalid numstat count")?;
            if v == b"-" {
                Ok(None)
            } else {
                Ok(Some(std::str::from_utf8(v)?.parse()?))
            }
        };
        let counts = (count(header.next())?, count(header.next())?);
        let mut name = header.next().context("missing numstat path")?;
        if name.is_empty() {
            path(records.next().context("missing numstat rename source")?)?;
            name = records
                .next()
                .context("missing numstat rename destination")?;
        }
        path(name)?;
        ensure!(
            output.insert(name.to_vec(), counts).is_none(),
            "duplicate numstat path"
        );
    }
    Ok(output)
}
